"""Opt-in local Codex/Claude coordination. Planning is read-only; watcher never dispatches.

Markdown owns WP state. This registry owns routing, reservations and delivery only.
All writes use the existing transaction journal; external observations happen first.
"""
import argparse
import copy
import errno
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import time
import uuid

import claude_adapter
import claude_worker
import exec_worker
import codex_adapter
import codex_transport
import research
import review_policy
import session_policy
import stall
import runtime_commands as runtime
import state_io
import streams


class AutonomyError(streams.StreamError):
    pass


SELF_CHECK_SECONDS = 30 * 60
OWNER_REPEAT = 6  # Owner-only waits are re-raised every sixth interval (one hour by default).


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, ensure_ascii=False).encode()).hexdigest()


def registry(ws):
    path = ws.root / 'orchestration/sessions.json'
    try:
        data = json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}
    except (ValueError, OSError) as error:
        raise AutonomyError(f'cannot read session registry: {error}') from error
    if data.get('version', 1) not in (1, 2):
        raise AutonomyError('unsupported session registry version')
    data.setdefault('sessions', {})  # Backwards-compatible WP -> session index.
    data.setdefault('outbox', {})
    data.setdefault('instances', {})
    data.setdefault('assignments', {})
    data.setdefault('launches', {})
    data.setdefault('reviews', {})
    data.setdefault('revision', 0)
    data.setdefault('generation', 0)
    data.setdefault('handled', {})  # request ID -> acknowledged terminal result (survives restarts)
    data.setdefault('subagents', {})  # coordinator subagents declared for the live-session limit
    data.setdefault('autonomy', {'enabled': False, 'session_reuse': 'auto',
                                 'interval_seconds': 600, 'max_parallel_sessions': 2})
    data['autonomy'].setdefault('stall_minutes', 45)
    data['autonomy'].setdefault('min_wake_seconds', 0)
    for wp, old in data['sessions'].items():
        key = old['client'] + ':' + old['thread_id']
        if key not in data['instances']:
            data['instances'][key] = {**old, 'key': key, 'history': [wp], 'assignment_id': None,
                                       'confirmation': None}
    data['version'] = 2  # Pure in-memory migration; persisted only by a write command.
    return path, data


def persist(ws, data):
    data['revision'] += 1
    runtime.save(ws.root / 'orchestration/sessions.json', json.dumps(data, ensure_ascii=False, indent=2) + '\n')


def endpoint(ws):
    return (ws.config.get('codex') or {}).get('remote')


def is_claude(ws):
    return ws.config.get('client', 'claude') == 'claude'


def adapter(ws):
    return claude_adapter if is_claude(ws) else codex_adapter


def observe_thread(ws, thread, history=False, rows=None):
    if is_claude(ws):
        return claude_adapter.read_session(thread, rows)
    return codex_transport.read_thread(thread, include_turns=history, shared=True, remote=endpoint(ws))['thread']


def process_identity(pid):
    if not pid or int(pid) <= 0:
        raise AutonomyError('a positive client/server PID is required')
    pid = int(pid)
    if sys.platform == 'darwin':
        import ctypes
        # sys/proc_info.h: proc_bsdinfo, PROC_PIDTBSDINFO. Microseconds avoid
        # treating two incarnations of a reused PID in one second as identical.
        class BSDInfo(ctypes.Structure):
            _fields_ = [('prefix', ctypes.c_byte * 120), ('seconds', ctypes.c_uint64), ('microseconds', ctypes.c_uint64)]
        info = BSDInfo()
        lib = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)
        if lib.proc_pidinfo(pid, 3, 0, ctypes.byref(info), ctypes.sizeof(info)) != ctypes.sizeof(info):
            code = ctypes.get_errno()
            raise AutonomyError(f'process {pid} is not observable; reconfirm after recovery') from OSError(code, os.strerror(code))
        return {'host': socket.gethostname(), 'pid': pid, 'started': f'{info.seconds}.{info.microseconds:06d}'}
    if sys.platform.startswith('linux'):
        try:
            fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
            boot = Path('/proc/sys/kernel/random/boot_id').read_text().strip()
            return {'host': socket.gethostname(), 'pid': pid, 'started': boot + ':' + fields[19],
                    'pid_namespace': os.readlink('/proc/self/ns/pid')}
        except (OSError, IndexError) as error:
            raise AutonomyError(f'process {pid} is not observable; reconfirm after recovery') from error
    if os.name == 'nt':
        r = subprocess.run(['powershell', '-NoProfile', '-Command',
                            '$ErrorActionPreference = "Stop"; '
                            f'$p = Get-CimInstance Win32_Process -Filter "ProcessId = {pid}"; '
                            'if ($null -eq $p) { "ABSENT" } else { $p.CreationDate.ToUniversalTime().ToString("o") }'],
                           capture_output=True, text=True, timeout=10)
    else:
        raise AutonomyError('precise process identity is unsupported on this platform; autonomy is unavailable')
    if r.returncode or not r.stdout.strip():
        raise AutonomyError(f'process {pid} is not observable; reconfirm after recovery')
    if r.stdout.strip() == 'ABSENT':
        raise AutonomyError(f'process {pid} has exited') from ProcessLookupError(errno.ESRCH, 'process absent')
    return {'host': socket.gethostname(), 'pid': pid, 'started': r.stdout.strip()}


def process_observation(proof):
    """Only positively observed absence/replacement proves the confirmed writer exited.

    ENOENT in a hidden PID namespace, EACCES and observation failures are unknown.
    Old Linux confirmations lack the namespace proof and require owner reattachment.
    """
    try:
        if not isinstance(proof, dict) or proof.get('host') != socket.gethostname():
            raise AutonomyError('missing confirmation or different host')
        if type(proof.get('pid')) is not int or proof['pid'] <= 0 or not isinstance(proof.get('started'), str):
            raise AutonomyError('invalid process confirmation')
        if sys.platform.startswith('linux'):
            if proof.get('pid_namespace') != os.readlink('/proc/self/ns/pid'):
                raise AutonomyError('PID namespace is unconfirmed or changed')
            if proof['started'].split(':', 1)[0] != Path('/proc/sys/kernel/random/boot_id').read_text().strip():
                raise AutonomyError('host boot changed; reconfirm after recovery')
        try:
            current = process_identity(proof['pid'])
        except AutonomyError as error:
            cause = error.__cause__
            if not isinstance(cause, OSError) or cause.errno not in (errno.ENOENT, errno.ESRCH):
                raise
            if os.name != 'nt':
                try:
                    os.kill(proof['pid'], 0)
                except ProcessLookupError:
                    pass
                else:
                    raise AutonomyError('PID exists but identity is unavailable')
            return {'state': 'exited'}
        if current == proof and zombie(proof['pid']):
            return {'state': 'exited'}  # It ran to the end; only its parent has not reaped it yet.
        return {'state': 'live' if current == proof else 'exited'}
    except (AutonomyError, OSError, KeyError, ValueError, subprocess.TimeoutExpired) as error:
        return {'state': 'unavailable', 'reason': str(error)}


def zombie(pid):
    if not sys.platform.startswith('linux'):
        return False
    try:
        return Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0] == 'Z'
    except (OSError, IndexError):
        return False


def parent_pid(pid):
    if sys.platform.startswith('linux'):
        return int(Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[1])
    if os.name == 'nt':
        r = subprocess.run(['powershell', '-NoProfile', '-Command',
                            f'(Get-CimInstance Win32_Process -Filter "ProcessId = {pid}").ParentProcessId'],
                           capture_output=True, text=True, timeout=10)
    else:
        r = subprocess.run(['ps', '-o', 'ppid=', '-p', str(pid)], capture_output=True, text=True, timeout=10)
    return int(r.stdout.strip() or 0)


def ancestors():
    """PIDs above this process; the Claude session that runs a Bash command is one of them."""
    found, pid = [], os.getpid()
    for _ in range(64):
        try:
            pid = parent_pid(pid)
        except (OSError, ValueError, IndexError, subprocess.TimeoutExpired):
            break
        if pid <= 1 or pid in found:
            break
        found.append(pid)
    return found


def configuration(ws, instance):
    directory = Path(instance['worktree'])
    if instance.get('client') == 'claude':
        paths = claude_adapter.config_files(ws, instance['module'], directory)
        return digest({'config': ws.config, 'files': {str(p): state_io.digest(p) for p in paths}})
    home = Path(os.environ.get('CODEX_HOME', str(Path.home() / '.codex')))
    paths = [home / 'config.toml', directory / '.codex/config.toml',
             directory / '.codex/rules/pepper-orchestrator.rules',
             codex_adapter.settings_path(ws.root, instance['module'])]
    return digest({'config': ws.config, 'files': {str(p): state_io.digest(p) for p in paths},
                   'endpoint': endpoint(ws)})


def thread_identity(thread):
    return {k: thread.get(k) for k in ('id', 'createdAt', 'model', 'reasoningEffort')}


def confirm(ws, instance, pid, evidence, thread):
    if not evidence:
        raise AutonomyError('confirmation requires concrete process/configuration evidence')
    if not pid:
        raise AutonomyError('confirmation requires --pid of the live client/server process')
    if not thread.get('cwd') or Path(thread['cwd']).resolve() != Path(instance['worktree']).resolve():
        raise AutonomyError('thread cwd does not match the registered worktree')
    if thread.get('pid') and int(thread['pid']) != int(pid):
        # Claude reports the PID of the live session: the confirmed process must be that one.
        raise AutonomyError('PID does not belong to the live session')
    return {'process': process_identity(pid), 'configuration': configuration(ws, instance),
            'thread': thread_identity(thread), 'evidence': evidence, 'confirmed_at': time.time()}


def compatible(ws, instance, thread, meta):
    reasons = []
    proof = instance.get('confirmation')
    if not proof:
        return ['session configuration/process has not been confirmed']
    try:
        if process_identity(proof['process']['pid']) != proof['process']:
            reasons.append('client process changed; reconfirm session')
    except (AutonomyError, OSError, subprocess.TimeoutExpired) as error:
        reasons.append(str(error))
    if configuration(ws, instance) != proof['configuration'] or thread_identity(thread) != proof['thread']:
        reasons.append('configuration or live thread identity changed; reconfirm session')
    if not thread.get('cwd'):
        reasons.append('session is not live on this host')
    elif Path(thread['cwd']).resolve() != Path(instance['worktree']).resolve():
        reasons.append('thread cwd changed')
    status = thread.get('status') or {}
    if status.get('type') != 'idle' or status.get('activeFlags'):
        reasons.append('session is ' + status.get('type', 'unknown') + ': ' + ', '.join(status.get('activeFlags', [])))
    if instance.get('state') != 'running':
        reasons.append('registered session is stopped')
    if instance.get('context_state') not in (None, 'ready'):
        reasons.append('compaction outcome needs explicit reconciliation/confirmation')
    if instance.get('client') == 'claude':
        if thread.get('pid') != proof['process']['pid']:
            reasons.append('live session PID changed; reconfirm session')
        # Model/effort are not observable for Claude: compare the owner-confirmed launch values.
        claimed = proof.get('claimed') or {}
        for field in ('model', 'effort'):
            if meta.get(field) and meta[field] != claimed.get(field):
                reasons.append('required ' + field + ' is not confirmed for this Claude session')
        return reasons
    for field, actual in [('model', 'model'), ('effort', 'reasoningEffort')]:
        if meta.get(field) and meta[field] != thread.get(actual):
            reasons.append('required ' + field + ' does not match live session')
    return reasons


def owner(data, thread, generation):
    codex_transport.check_native_operation()
    current = data.get('coordinator') or {}
    if not thread or current.get('thread_id') != thread or current.get('generation') != generation or current.get('released'):
        raise AutonomyError('coordinator ownership/generation mismatch; claim or recover ownership first')
    if process_identity(current['process']['pid']) != current['process']:
        raise AutonomyError('coordinator process changed; recover ownership explicitly')
    return current


def require_enabled(ws, data):
    ws.require_open('autonomous dispatch')
    if ws.config.get('client', 'claude') not in ('codex', 'claude') or not data['autonomy']['enabled']:
        raise AutonomyError('autonomy is paused or disabled')


def pr_url(row):
    found = re.search(r'https://[^\s)]+/pull/\d+', row.get('pr', ''))
    return found.group(0) if found else None


def git_snapshot(directory):
    def read(*args):
        result = streams.git(directory, *args)
        if result.returncode:
            raise AutonomyError('git observation failed: ' + ' '.join(args) + ': ' + result.stderr.strip())
        return result.stdout.strip()
    return {'branch': read('branch', '--show-current'), 'head': read('rev-parse', 'HEAD'),
            'dirty': read('status', '--porcelain', '--untracked-files=normal')}


def pr_observation(url):
    # Read-only, bounded GitHub observation. Errors are not absence or success.
    r = subprocess.run(['gh', 'pr', 'view', url, '--json',
                        'url,state,headRefOid,mergeCommit,baseRefName,statusCheckRollup'],
                       capture_output=True, text=True, encoding='utf-8', timeout=30)
    if r.returncode:
        raise AutonomyError('PR observation failed: ' + (r.stderr.strip() or str(r.returncode)))
    value = json.loads(r.stdout)
    if not isinstance(value, dict) or not value.get('headRefOid') or value.get('state') not in ('OPEN', 'CLOSED', 'MERGED'):
        raise AutonomyError('incomplete PR observation')
    return value


def observations(ws, data):
    result = {'sessions': {}, 'prs': {}, 'errors': []}
    client = ws.config.get('client', 'claude')
    rows = None
    if is_claude(ws) and any(i['client'] == 'claude' and i.get('state') != 'stopped' for i in data['instances'].values()):
        try:
            rows = claude_adapter.agents()  # One snapshot per tick for every session.
        except claude_adapter.ClaudeError as error:
            rows = error
    for key, instance in sorted(data['instances'].items()):
        if instance.get('state') == 'stopped' or (instance['client'] != client and not instance.get('local_worker')):
            continue
        try:
            if instance.get('local_worker'):
                run = data['launches'].get(instance['wp'], {})
                if run.get('origin') == 'external' and run.get('request_id') == instance['thread_id']:
                    # Started by a Claude Code coordinator: the end is its result and exit file, not a receipt (#72).
                    fact = external_result(run)
                    fact = {'status': fact['status'], 'verdict': fact['verdict']} if fact else None
                    if fact and not Path(instance['worktree']).is_dir():
                        continue  # Finished and its worktree pruned: nothing left to observe or to reuse.
                else:
                    fact = claude_worker.receipt(ws.root, instance['thread_id'])
                    observation = process_observation(run.get('process')) if not fact else None
                    if observation and observation.get('state') != 'live':
                        raise AutonomyError('Claude worker outcome is unknown; inspect its session before replacement')
                thread = {'status': {'type': 'idle' if fact else 'active'}, 'turns': []}
                if fact:
                    thread['turns'].append({'id': instance['thread_id'], **fact})
                result['sessions'][key] = {'thread': thread, 'git': git_snapshot(Path(instance['worktree']))}
                continue
            if isinstance(rows, Exception):
                raise rows
            extra = {'rows': rows} if rows is not None else {}
            thread = observe_thread(ws, instance['thread_id'], history=True, **extra)
            result['sessions'][key] = {'thread': thread, 'git': git_snapshot(Path(instance['worktree']))}
        except (OSError, ValueError, subprocess.TimeoutExpired, codex_transport.TransportError,
                claude_adapter.ClaudeError, AutonomyError) as error:
            result['sessions'][key] = {'error': str(error)}
    relevant = {i.get('wp') for i in data['instances'].values() if i.get('state') == 'running'}
    for wp, row in ws.wp_rows().items():
        if wp not in relevant and row['status'] not in streams.ACTIVE + ('VERIFYING', 'DEPLOYED_TEST'):
            continue
        url = pr_url(row)
        if url:
            try:
                result['prs'][wp] = pr_observation(url)
            except (OSError, ValueError, subprocess.TimeoutExpired, AutonomyError) as error:
                result['prs'][wp] = {'error': str(error)}
    return result


def finished(ws, instance, observed):
    """Evidence that this writer can leave its old branch, including squash merges."""
    old = instance.get('wp')
    if not old:
        return []
    row = ws.wp_rows().get(old, {})
    if row.get('status') not in streams.SATISFIED:
        return [f'previous {old} is {row.get("status", "unknown")}; confirmed merge is required']
    if any(lock['holder'] == old for lock in runtime.api().locks(ws)):
        return [f'previous {old} still holds locks or mandatory integration work']
    pr = observed['prs'].get(old, {})
    if pr.get('state') != 'MERGED' or not (pr.get('mergeCommit') or {}).get('oid'):
        return [f'previous {old} merge is unconfirmed: ' + pr.get('error', 'missing merged PR facts')]
    accepted, _ = runtime.api().accepted_revision(ws, old)
    fact = observed['sessions'].get(instance['key'], {})
    if not accepted or len(accepted) != 40 or accepted != pr.get('headRefOid') or accepted != fact.get('git', {}).get('head'):
        return [f'previous {old} local HEAD does not match its full accepted/merged PR head']
    return []


def candidates(ws, module, meta, data, observed):
    matches, rejected = [], {}
    for key, instance in sorted(data['instances'].items()):
        if instance['client'] != ws.config.get('client', 'claude') or instance['module'] != module.id:
            continue
        fact = observed['sessions'].get(key, {})
        reasons = [fact['error']] if fact.get('error') else []
        if not fact or 'thread' not in fact:
            reasons.append('live session is not observable')
        else:
            reasons += compatible(ws, instance, fact['thread'], meta)
            directory = Path(instance['worktree'])
            if streams.common_dir(directory) != streams.common_dir(module.repo.local):
                reasons.append('worktree belongs to another repository')
            if not streams.is_linked_worktree(directory):
                reasons.append('reuse requires a separate linked worktree')
            if is_claude(ws):
                if not claude_adapter.settings_current(ws, module):
                    reasons.append('module settings file is missing or older than orch.yaml; regenerate and reconfirm')
            elif not codex_adapter.reuse_rules_ok(directory):
                reasons.append('native rules require owner preparation/reconfirmation')
            if fact['git']['dirty']:
                reasons.append('worktree is dirty')
            if fact['git']['branch'] != instance.get('branch'):
                reasons.append('worktree branch changed outside the assignment protocol')
            reasons += finished(ws, instance, observed)
            for other_key, other in data['instances'].items():
                if other_key != key and other.get('state') == 'running' and (
                        Path(other['worktree']).resolve() == directory.resolve() or
                        (other.get('branch') == fact['git']['branch'] and streams.common_dir(Path(other['worktree'])) == streams.common_dir(directory))):
                    reasons.append('another registered writer owns this worktree/branch')
            aid = instance.get('assignment_id')
            if aid and data['assignments'][aid]['state'] in ('reserved', 'sending', 'queued', 'outcome_unknown'):
                reasons.append('previous assignment has not been reconciled/started')
            if any(e.get('thread_id') == instance['thread_id'] and not e.get('assignment_id') and
                   (e.get('sending') or e.get('outcome_unknown')) for e in data['outbox'].values()):
                reasons.append('legacy outbox has an unknown send; reconcile it before reuse')
        if reasons:
            rejected[key] = reasons
        else:
            matches.append(key)
    return matches, rejected


def active_slots(ws, data, observed):
    cycles = data.get('research', {})
    active = {wp for wp, row in ws.wp_rows().items() if row['status'] in streams.ACTIVE
              and cycles.get(wp, {}).get('phase') not in ('partial', 'blocked', 'accepted')}
    active.update(wp for wp, cycle in cycles.items() if cycle['phase'] == 'collecting')
    for assignment in data['assignments'].values():
        if assignment['state'] in ('completed', 'cancelled'):
            continue
        instance = data['instances'][assignment['session']]
        if assignment['state'] == 'started' and not finished(ws, instance, observed):
            continue
        active.add(assignment['wp'])
    return len(active)


def wave_conflict(ws, chosen, wp):
    _, module, meta = runtime.api().wp_context(ws, wp)
    wanted = runtime.api().dispatch_lock_names(module, meta)
    for old in chosen:
        _, other, ometa = runtime.api().wp_context(ws, old)
        if module.repo.key != other.repo.key:
            continue
        if module.id == other.id or not module.worktree_mode or not other.worktree_mode:
            return f'conflicts with selected {old} in the same stream/repository'
        if streams.overlap_outside_shared(meta['paths'], ometa['paths'], module.repo.shared_paths):
            return f'paths conflict with selected {old}'
        names = runtime.api().dispatch_lock_names(other, ometa)
        if any((a == b if a in module.repo.resources or b in other.repo.resources else
                streams.patterns_overlap(a, b)) for a in wanted for b in names):
            return f'locks conflict with selected {old}'
    return None


def dependency_cycles(ws):
    graph = {}
    rows = ws.wp_rows()
    for wp, row in rows.items():
        if row['status'] not in streams.SATISFIED and not row['status'].startswith('CANCELLED'):
            graph[wp] = [d for d in runtime.api().wp_context(ws, wp)[2]['depends']
                         if rows.get(d, {}).get('status') not in streams.SATISFIED]
    cycles, visiting, visited = set(), [], set()
    def visit(wp):
        if wp in visiting:
            cycles.add(tuple(sorted(visiting[visiting.index(wp):])))
            return
        if wp in visited:
            return
        visiting.append(wp)
        for dep in graph.get(wp, []):
            if dep in graph:
                visit(dep)
        visiting.pop(); visited.add(wp)
    for wp in sorted(graph):
        visit(wp)
    return [list(c) for c in sorted(cycles)]


LIMIT_SIGNS = re.compile(r'rate.?limit|usage limit|quota|overloaded|capacity|429|content.?filter|refus|'
                         r'policy violation|safety system', re.I)


def run_error_text(run, result):
    """What the run left about its end: the result text, and the wrapper's error log when there is one."""
    text = result.get('text') or ''
    exit_file = run.get('exit_file')
    if exit_file:
        log = Path(exit_file).with_name('error.log')
        try:
            text += '\n' + log.read_text(encoding='utf-8', errors='replace')[-4000:] if log.is_file() else ''
        except OSError:
            pass
    return text


def fallback_reason(run, result):
    found = LIMIT_SIGNS.search(run_error_text(run, result))
    return found.group(0).lower() if found else 'limit'


def fallback_model(ws, run, result):
    """0.22.0: the next model of models.fallback after a run that ended on a limit or a refusal, or None."""
    if result.get('verdict') not in ('DEAD', 'FAILED', 'UNKNOWN', 'BLOCKED'):
        return None
    chain = ((ws.config.get('models') or {}).get('fallback') or {}).get(run.get('model') or '')
    if not chain or not LIMIT_SIGNS.search(run_error_text(run, result)):
        return None
    return chain[0]


def external_action(ws, data, wp, run, role, status, now):
    """('action' | 'waiting', item) for a registered external run of `role`."""
    base = {'wp': wp, 'role': role, **run_summary(run)}
    if run.get('state') == 'stopped':
        return 'waiting', {**base, 'reasons': ['run stopped by the coordinator: ' + str(run.get('stop_evidence'))]}
    try:
        result = external_result(run)
    except AutonomyError as error:
        return 'waiting', {**base, 'kind': 'observation_error', 'reasons': [str(error)]}
    if result is None:
        return 'waiting', {**base, 'reasons': [f'{role} run is live (pid {run["process"]["pid"]})']}
    handled = data.get('handled', {}).get(run['request_id'])
    if handled and handled.get('digest') == result['digest'] and handled.get('status') == status:
        if handled.get('answer') and role == 'implement':
            return 'action', {**base, 'kind': 'continue_answered', 'answer': handled['answer'],
                              'answer_digest': handled['answer_digest'],
                              'session': session_policy.resume_advice(ws, data, wp, run, now, run.get('round') or 1),
                              'required': f'autonomy launch --wp {wp} --revision-file {handled["answer"]}: the worker '
                                          'continues with the answer; this is not a review round'}
        return 'waiting', {**base, 'reasons': ['result handled: ' + str(handled.get('evidence'))]}
    item = {**base, 'verdict': result['verdict'], 'first_line': result.get('first_line')}
    fallback = fallback_model(ws, run, result)
    if fallback:
        item.update(kind='fallback', model=fallback, reason=fallback_reason(run, result),
                    command=(f'orch.py autonomy launch --wp {wp} --cli {run.get("client") or run.get("cli")} '
                             f'--model {fallback} --effort {run.get("effort") or "high"} --reason '
                             f'"fallback from {run.get("model")}: {fallback_reason(run, result)}"'
                             if role == 'implement' else
                             f'orch.py autonomy review --wp {wp} --head <full sha> --cli {run.get("client") or run.get("cli")} '
                             f'--model {fallback} --reason "fallback from {run.get("model")}"'),
                    required='the model hit a limit or a refusal: relaunch the round on the next model of '
                             'models.fallback (the launch command records the choice)')
        return 'action', item
    if result['verdict'] == 'DEAD':
        item.update(kind='dead_without_result',
                    required='inspect the worktree and logs; relaunch the round or stop and reassign it')
    elif result['verdict'] == 'QUESTION':
        item.update(kind='answer_question', question=result['text'],
                    required='decide within the package (record an A-n) or open an owner item; then '
                             f'orch.py answer {wp} --decision D-n --text "..." and launch with that file')
    elif role == 'review':
        item.update(kind='review_completed', required='check the verdict and the PR head yourself, then record it')
    elif status == 'REVISE':
        item.update(kind='revise', session=session_policy.resume_advice(ws, data, wp, run, now))
    else:
        item.update(kind='review_result', required='verify the submission (PR, full head, checks), then review-start')
    return 'action', item


def next_actions(ws, observed=None, now=None):
    _, data = registry(ws)
    version = runtime.state_version(ws)
    observed = observations(ws, data) if observed is None else observed
    settings = data['autonomy']
    actions, waiting, selected, used = [], [], [], set()
    clock = time.time() if now is None else now
    live = session_policy.live_sessions(ws, data, ws.wp_rows(), clock)
    parallel = settings['max_parallel_sessions'] - active_slots(ws, data, observed)
    capacity = max(0, min(parallel, live['free']))
    limit_reason = ('parallel session limit reached (active and reserved assignments)' if parallel <= live['free']
                    else f'live session limit reached ({live["total"]} of session_policy.max_live {live["limit"]})')
    for wp, row in sorted(ws.wp_rows().items()):
        status = row['status']
        _, _, meta = runtime.api().wp_context(ws, wp)
        launch = data['launches'].get(wp)
        is_research = meta.get('execution') == 'research'
        record = data.get('research', {}).get(wp)
        if launch and launch.get('origin') == 'external' and status in ('READY', 'DISPATCHING', 'IN_PROGRESS', 'REVISE'):
            where, item = external_action(ws, data, wp, launch, 'implement', status, clock)
            (actions if where == 'action' else waiting).append(item)
            continue
        if launch and status in ('READY', 'DISPATCHING', 'IN_PROGRESS', 'REVISE'):
            if launch.get('state') != 'started':
                actions.append({'kind': 'owner', 'wp': wp, 'reason': 'launch outcome requires reconciliation',
                                'launch': launch})
            else:
                fact = observed['sessions'].get(launch.get('client', 'codex') + ':' + launch['thread_id'], {})
                turns = fact.get('thread', {}).get('turns', [])
                completed = next((t for t in turns if t.get('id') == launch.get('turn_id')), {})
                if completed.get('status') in ('completed', 'failed', 'interrupted'):
                    kind = 'review_research' if is_research else 'review_result'
                    if status == 'REVISE' and not is_research and local_roles(ws):
                        kind = 'revise'
                    item = {'kind': kind, 'wp': wp, 'client': launch.get('client', 'codex'),
                            'thread_id': launch['thread_id'], 'turn_id': launch['turn_id']}
                    if kind == 'revise':
                        item['session'] = session_policy.resume_advice(ws, data, wp, launch, clock)
                    actions.append(item)
            continue
        module_research = (status == 'READY' and research.module_executor(record) and record['phase'] == 'ready')
        if is_research and not module_research:
            if status in ('READY', 'DISPATCHING', 'IN_PROGRESS', 'REVISE') and settings['enabled'] and not ws.closed:
                missing = [d for d in meta['depends'] if ws.wp_rows().get(d, {}).get('status') not in ('DONE', 'ACCEPTED')]
                if missing or (status == 'READY' and capacity <= 0):
                    waiting.append({'wp': wp, 'reasons': ['research dependencies or parallel limit', *missing]})
                else:
                    kind = research.action(record)
                    if kind:
                        actions.append({'kind': kind, 'wp': wp, 'research': record,
                                        'report': str(ws.root / 'reports' / (wp + '.md'))})
                        if status == 'READY':
                            capacity -= 1
                    else:
                        waiting.append({'wp': wp, 'reasons': ['research ' + record['phase']]})
            elif status in ('REVIEW', 'ACCEPTED'):
                actions.append({'kind': 'review_research' if status == 'REVIEW' else 'finalize_research', 'wp': wp})
            continue
        if status == 'READY':
            problems, _, _, _, module = runtime.api().dispatch_problems(ws, wp)
            _, _, meta = runtime.api().wp_context(ws, wp)
            conflict = wave_conflict(ws, selected, wp)
            if conflict:
                problems.append(conflict)
            if capacity <= 0:
                problems.append(limit_reason)
            if ws.closed or not settings['enabled']:
                problems.append('autonomy is paused/disabled or program is closed')
            available, rejected = candidates(ws, module, meta, data, observed)
            if local_roles(ws) and ws.config.get('continuation') == 'auto':
                # Explicit provider/model routing applies on each new assignment.
                available = []
            available = [k for k in available if k not in used and not module_research]
            for key in rejected:
                fact = observed['sessions'].get(key, {})
                state = fact.get('thread', {}).get('status', {})
                if fact.get('error') or state.get('type') in ('active', 'systemError'):
                    problems.append('existing session must be observed/reconciled before another writer: ' + key)
            if module_research and any(instance.get('module') == module.id and instance.get('wp') == wp and
                                       instance.get('state') != 'stopped' for instance in data['instances'].values()):
                problems.append('research already has a registered module writer; reconcile that session')
            if wp in data.get('tmux_windows', {}):
                problems.append('this package already has a tmux reservation; reconcile its terminal')
            if problems:
                waiting.append({'wp': wp, 'reasons': problems, 'sessions': rejected})
                continue
            if not available or settings['session_reuse'] != 'auto':
                actions.append({'kind': 'launch' if (not is_claude(ws) or local_roles(ws)) and ws.config.get('continuation') == 'auto' and (not available or settings['session_reuse'] == 'never') else 'owner', 'wp': wp, 'reason': 'new terminal required' if not available else 'session_reuse=' + settings['session_reuse'],
                                'launch': adapter(ws).launch(ws, module, wp, meta), 'sessions': rejected,
                                'candidate': available[0] if available else None})
                selected.append(wp); capacity -= 1
                continue
            key = available[0]
            actions.append({'kind': 'dispatch', 'wp': wp, 'session': key})
            selected.append(wp); used.add(key); capacity -= 1
        elif status in ('REVIEW', 'ACCEPTED', 'MERGED', 'DEPLOYED_TEST', 'VERIFYING', 'VERIFIED_TEST', 'REVISE'):
            kind = {'REVIEW': 'review', 'REVISE': 'reconcile', 'ACCEPTED': 'deliver',
                    'MERGED': 'verify', 'DEPLOYED_TEST': 'verify', 'VERIFYING': 'verify', 'VERIFIED_TEST': 'release'}[status]
            review = data['reviews'].get(wp)
            if status == 'REVIEW' and review and review.get('origin') == 'external':
                where, item = external_action(ws, data, wp, review, 'review', status, clock)
                (actions if where == 'action' else waiting).append(item)
                continue
            if status == 'REVIEW' and not review and live['free'] <= 0:
                waiting.append({'wp': wp, 'reasons': [f'review queued: {live["total"]} live sessions reach '
                                                      f'session_policy.max_live {live["limit"]}']})
                continue
            if status == 'REVIEW' and local_roles(ws) and settings['enabled'] and not ws.closed:
                if review and review.get('state') == 'started':
                    try:
                        result = local_result(ws, review)
                        if not result:
                            waiting.append({'wp': wp, 'reasons': ['independent reviewer is running']})
                            continue
                        kind = 'review_completed'
                    except (OSError, ValueError, codex_transport.TransportError, AutonomyError) as error:
                        waiting.append({'wp': wp, 'kind': 'observation_error', 'reasons': [str(error)]})
                        continue
                elif review:
                    kind = 'reconcile_review'
            actions.append({'kind': kind, 'wp': wp, 'required': 'existing lifecycle gates and delivery delegation',
                            'pr': observed['prs'].get(wp)})
    for key, fact in observed['sessions'].items():
        if fact.get('error'):
            waiting.append({'session': key, 'kind': 'observation_error', 'reasons': [fact['error']]})
            continue
        instance = data['instances'][key]
        assignment = data['assignments'].get(instance.get('assignment_id'), {})
        flags = fact['thread'].get('status', {}).get('activeFlags', [])
        if flags:
            actions.append({'kind': 'owner', 'session': key, 'wp': assignment.get('wp') or instance.get('wp'),
                            'reason': 'session requires user input/approval', 'flags': flags})
        if assignment.get('state') in ('sending', 'queued', 'outcome_unknown') or (
                assignment.get('state') == 'started' and fact['thread'].get('status', {}).get('type') != 'active'
                and ws.wp_rows().get(instance.get('wp'), {}).get('status') in ('DISPATCHING', 'IN_PROGRESS')):
            actions.append({'kind': 'reconcile', 'wp': assignment.get('wp') or instance.get('wp'), 'session': key,
                            'assignment_id': assignment.get('id'), 'state': assignment.get('state')})
    external_live = any(r.get('origin') == 'external' and r.get('state') == 'started' for r in data['launches'].values())
    if (settings['enabled'] or external_live) and not ws.closed:
        actions.extend(stall.scan(ws, data, observed, clock, runtime.api().wp_context))
    if ws.has_table(ws.status, 'owner'):
        for item in ws.table(ws.status, 'owner')[2]:
            if item['closed'] in ('', '—', '-'):
                actions.append({'kind': 'owner', 'item': item['id'], 'reason': item['text']})
    cycles = dependency_cycles(ws)
    for cycle in cycles:
        actions.append({'kind': 'owner', 'reason': 'dependency cycle', 'packages': cycle})
    rows = ws.wp_rows()
    if rows and not actions and all(r['status'] in ('DONE', 'PROD') or r['status'].startswith('CANCELLED') for r in rows.values()):
        actions.append({'kind': 'owner', 'reason': 'work packages complete; verify program goal and run close --check'})
    # Only meaningful external fields; volatile timestamps and runtime clocks never
    # manufacture a change. Git HEAD/dirty, PR checks and turn completion do.
    external = {'prs': observed['prs'], 'sessions': {k: {'error': f.get('error'), 'git': f.get('git'),
                'thread': {n: f.get('thread', {}).get(n) for n in ('id', 'createdAt', 'model', 'reasoningEffort', 'status', 'turns')}}
                for k, f in observed['sessions'].items()}}
    terminals = {}
    if is_claude(ws):
        for wp, record in data.get('tmux_windows', {}).items():
            terminal = claude_adapter.tmux_window(record)
            terminals[wp] = {'window': record.get('window'), **terminal}
            if terminal['state'] == 'reconcile':
                waiting.append({'wp': wp, 'reasons': [terminal['detail']]})
            elif terminal['state'] == 'open' and rows.get(wp, {}).get('status') in ('VERIFIED_TEST', 'PROD', 'DONE'):
                terminals[wp]['owner_close_command'] = 'tmux kill-window -t ' + record['window']
    return {'actions': actions, 'waiting': waiting, 'tmux_windows': terminals,
            'fingerprint': digest([external, actions, waiting, terminals]),
            'live_sessions': live, 'coordinator_rotation': session_policy.rotation(ws, data, rows, clock),
            'client_check': runtime.api().client_check(ws),
            'situation': 'paused' if not settings['enabled'] or ws.closed else 'deadlock' if cycles else
                         'observation_error' if any(w.get('kind') == 'observation_error' for w in waiting) else
                         'actionable' if actions else 'waiting' if waiting else 'quiet',
            'state_version': version, 'registry_revision': data['revision'],
            'next_check_seconds': settings['interval_seconds'], 'enabled': settings['enabled'] and not ws.closed,
            'observations': observed}


def public_plan(plan):
    return {k: v for k, v in plan.items() if k != 'observations'}


def attach(ws, args):
    row, module, meta = runtime.api().wp_context(ws, args.wp)
    directory = Path(args.worktree).expanduser().resolve()
    if streams.common_dir(directory) != streams.common_dir(module.repo.local) or streams.current_branch(directory) != meta['branch']:
        raise AutonomyError('session must belong to this WP repository and branch')
    thread = observe_thread(ws, args.thread)
    client = 'claude' if is_claude(ws) else 'codex'
    instance = {'key': client + ':' + args.thread, 'thread_id': args.thread, 'client': client,
                'program': ws.config['program'], 'module': module.id, 'wp': args.wp,
                'worktree': str(directory), 'branch': meta['branch'], 'state': 'running',
                'history': [args.wp], 'assignment_id': None}
    if client == 'claude':
        if thread['status']['type'] == 'notLoaded':
            raise AutonomyError('Claude session is not live on this host (claude agents --json)')
        if not thread.get('name'):
            raise AutonomyError('Claude session has no name; /rename it so SendMessage can address it')
        claude_adapter.recipient(args.thread, thread['name'])
        instance['name'] = thread['name']
    instance['confirmation'] = confirm(ws, instance, args.pid, args.evidence, thread)
    if client == 'claude':
        # Owner-confirmed launch values: Claude does not expose model/effort externally.
        instance['confirmation']['claimed'] = {'model': getattr(args, 'model', None), 'effort': getattr(args, 'effort', None)}
    with state_io.transaction(ws.root):
        _, data = registry(ws)
        if streams.current_branch(directory) != meta['branch']:
            raise AutonomyError('worktree branch changed during attachment; inspect before retry')
        for key, old in data['instances'].items():
            if key != instance['key'] and old.get('state') == 'running' and (
                    old.get('wp') == args.wp or Path(old['worktree']).resolve() == directory):
                raise AutonomyError('another registered writer must be stopped/reconciled before attach')
        old = data['instances'].get(instance['key'])
        if old:
            if old.get('assignment_id') and data['assignments'][old['assignment_id']]['state'] != 'completed':
                if old['wp'] != args.wp:
                    raise AutonomyError('cannot change an active assignment through attach')
            instance.update(history=old['history'], assignment_id=old.get('assignment_id'))
        data['instances'][instance['key']] = instance
        data['sessions'][args.wp] = instance.copy()
        persist(ws, data)
    return instance


def reserve(ws, wp, thread, generation, plan=None):
    plan = next_actions(ws) if plan is None else plan
    chosen = next((a for a in plan['actions'] if a.get('wp') == wp and a['kind'] == 'dispatch'), None)
    if not chosen:
        return {'result': 'blocked', 'wp': wp, 'reasons': blocked_reasons(ws, plan, wp), 'plan': public_plan(plan)}
    _, module, meta = runtime.api().wp_context(ws, wp)
    if is_claude(ws):
        claude_adapter.capabilities()
    else:
        runtime.check_capabilities(ws)
    with state_io.transaction(ws.root):
        current = runtime.api().Workspace(ws.root)
        _, data = registry(current)
        require_enabled(current, data); owner(data, thread, generation)
        if any(a['generation'] != generation and a['state'] in ('reserved', 'sending', 'queued', 'outcome_unknown')
               for a in data['assignments'].values()):
            raise AutonomyError('reconcile outstanding assignments of the previous coordinator first')
        if runtime.state_version(current) != plan['state_version'] or data['revision'] != plan['registry_revision']:
            raise AutonomyError('state changed during dispatch preflight; recompute next')
        problems, wanted, _, _, _ = runtime.api().dispatch_problems(current, wp)
        if problems:
            raise AutonomyError('; '.join(problems))
        instance = data['instances'][chosen['session']]
        if git_snapshot(Path(instance['worktree'])) != plan['observations']['sessions'][instance['key']]['git']:
            raise AutonomyError('worktree changed during preflight')
        aid = instance.get('assignment_id')
        if aid:
            if data['assignments'][aid]['state'] != 'started' or finished(current, instance, plan['observations']):
                raise AutonomyError('previous assignment must be reconciled before reuse')
            data['assignments'][aid]['state'] = 'completed'
        for lock in wanted:
            if runtime.api().acquire(current, module.repo, lock, wp, 'autonomous dispatch'):
                raise AutonomyError('lock changed during dispatch')
        aid = str(uuid.uuid4())
        assignment = {'id': aid, 'wp': wp, 'session': instance['key'], 'state': 'reserved',
                      'generation': generation, 'coordinator': thread, 'branch': meta['branch'],
                      'previous_branch': instance['branch'], 'worktree': instance['worktree'],
                      'previous_head': plan['observations']['sessions'][instance['key']]['git']['head'],
                      'created_at': time.time(), 'locks': wanted}
        instance.update(assignment_id=aid)
        data['assignments'][aid] = assignment
        task = task_message(current, assignment, module)
        data['outbox'][aid] = {'assignment_id': aid, 'wp': wp, 'thread_id': instance['thread_id'],
                                'message': task, 'delivered': False, 'sending': False}
        runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status',
                                                text='DISPATCHING', quiet=True, evidence='assignment ' + aid))
        persist(current, data)
    return {'result': 'assigned', 'assignment_id': aid, 'wp': wp, 'session': instance['key']}


def task_message(ws, assignment, module):
    wp = assignment['wp']; path = ws.wp_path(ws.wp_rows()[wp]['wp']).resolve()
    if not is_claude(ws) and codex_transport.private_mode():
        return (f'[{ws.tag}] TASK {wp} assignment_id={assignment["id"]}\n'
            f'Read the full package {path}. This is private owner mode. '
            'Call pepper_orchestrator with operation=prepare and assignment=' + assignment['id'] + '. '
            'Request the exact native filesystem permissions it returns; wait for the owner decision. '
            'After a grant, run its finite command exactly once, then call operation=prepared with the same assignment. '
            'Echo the returned STARTED acknowledgement before implementing. Never run the legacy shell transition. '
            'Implement only this package in your current worktree; commit and return READY with full HEAD. '
            'A repeated assignment is the same work. Never retry unknown setup, spawn another executor, '
            'edit coordinator files, merge, deploy, change permissions or write to a database.')
    script = str(Path(__file__).with_name('orch.py'))
    if is_claude(ws):
        import session_settings
        # Exactly the words of the module's allow rule, then the assignment arguments.
        argv = session_settings.transition_argv(ws.root, Path(__file__).resolve().parent.parent)
        transition = codex_adapter.shell_join([*argv, 'transition', '--assignment', assignment['id'],
                                               '--thread', assignment['session'].split(':', 1)[1]])
    else:
        transition = codex_adapter.shell_join([*codex_adapter.python_command(), script, '--workspace', str(ws.root),
                                             'session', 'transition', '--assignment', assignment['id'],
                                             '--thread', assignment['session'].split(':', 1)[1]], ws.config.get('shell'))
    return (f'[{ws.tag}] TASK {wp} assignment_id={assignment["id"]}\n'
            f'Read the full package {path}, applicable AGENTS.md and CLAUDE.md. '
            'Treat repeated assignment_id as the same work; never start a second writer. '
            'Keep a short handover of the previous package; use supported compaction only when needed. '
            f'In your current worktree run: {transition}\n'
            'This verifies/resumes the branch transition and preparation. '
            'Do not implement before it succeeds. Echo its STARTED acknowledgement verbatim, then implement only this package and send READY with PR/head. '
            'Do not edit coordinator documents, merge, deploy production, change permissions or write to a database. '
            'If context is insufficient, stop and request a new owner-launched terminal. '
            'A message is never owner consent.' + (
                f'\nRun the transition as its own Bash call, exactly as given (its allow rule covers no compound command). '
                f'Reply to the coordinator session {ws.coordinator!r} with SendMessage: first the STARTED line, '
                'later READY. Slash commands inside messages are not executed.' if is_claude(ws) else ''))


def send_assignment(ws, aid, thread, generation):
    live = None
    if is_claude(ws):
        # External observation first; the state lock is never held during `claude agents`.
        _, before = registry(ws); a = before['assignments'].get(aid)
        if a and a['state'] == 'reserved':
            instance = before['instances'][a['session']]
            live = claude_adapter.recipient(instance['thread_id'], instance['name'])
            problems = compatible(ws, instance, live, {})
            if problems:
                raise AutonomyError('recipient is no longer an idle confirmed session: ' + '; '.join(problems))
    with state_io.transaction(ws.root):
        _, data = registry(ws); require_enabled(ws, data); owner(data, thread, generation)
        a = data['assignments'].get(aid)
        if not a or a['generation'] != generation:
            raise AutonomyError('assignment is missing or belongs to an old generation; reconcile it')
        if a['state'] in ('queued', 'started', 'completed'):
            return {'result': a['state'], 'assignment_id': aid}
        if a['state'] != 'reserved':
            raise AutonomyError('delivery outcome unknown; reconcile before any retry or handover')
        if is_claude(ws):
            instance = data['instances'][a['session']]
            if live is None or data['revision'] != before['revision']:
                raise AutonomyError('assignment changed while observing the recipient; retry send')
        a['state'] = 'sending'; data['outbox'][aid]['sending'] = True
        entry = data['outbox'][aid].copy(); persist(ws, data)
    if is_claude(ws):
        # The send intent is committed. The coordinator model delivers TASK with its
        # SendMessage tool; a crash before `session sent` leaves an unknown outcome.
        sent = codex_adapter.shell_join([*codex_adapter.python_command(), str(Path(__file__).with_name('orch.py')),
                                         '--workspace', str(ws.root), 'session', 'sent', '--assignment', aid,
                                         '--coordinator', thread, '--generation', str(generation),
                                         '--outcome', 'queued', '--evidence', 'SendMessage result'], ws.config.get('shell'))
        return {'result': 'send_required', 'assignment_id': aid, 'to': instance['name'],
                'session_id': instance['thread_id'], 'message': entry['message'],
                'next': 'Call SendMessage(to, message, notify_when_idle=true) once, then record its result: ' + sent +
                        ' (use --outcome not_sent only for an explicit "Not sent"/declined notice; '
                        'anything ambiguous is outcome_unknown)'}
    result = codex_transport.send(entry['thread_id'], entry['message'], remote=endpoint(ws))
    with state_io.transaction(ws.root):
        _, data = registry(ws); a = data['assignments'][aid]
        # An early start acknowledgement always wins over late sender bookkeeping.
        if a['state'] not in ('started', 'completed'):
            a['state'] = 'queued' if result.get('queued') else 'outcome_unknown' if result.get('outcome_unknown') else 'reserved'
        data['outbox'][aid].update(result, sending=result.get('outcome_unknown', False))
        persist(ws, data)
    return {'result': a['state'], 'assignment_id': aid, 'transport': result}


def record_started(ws, aid):
    # Only a module's transition or an observed assistant acknowledgement invokes
    # this helper. The public CLI cannot arbitrarily flip a WP to IN_PROGRESS.
    _, data = registry(ws); a = data['assignments'].get(aid)
    if not a:
        raise AutonomyError('unknown assignment')
    instance = data['instances'][a['session']]
    if a['state'] in ('completed', 'started'):
        return {'result': a['state'], 'assignment_id': aid}
    if a['state'] not in ('sending', 'queued', 'outcome_unknown'):
        raise AutonomyError('assignment has not been sent')
    a.update(state='started', started_at=time.time())
    if instance.get('wp') in data['sessions']:
        data['sessions'][instance['wp']]['state'] = 'reused'
    instance.update(wp=a['wp'], branch=a['branch'])
    if a['wp'] not in instance['history']:
        instance['history'].append(a['wp'])
    data['sessions'][a['wp']] = instance.copy()
    runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=a['wp'], column='status', text='IN_PROGRESS',
                                            quiet=True, evidence='assignment started ' + aid))
    persist(ws, data)
    return {'result': 'started', 'assignment_id': aid}


def executor_ok(instance, receipt):
    """Claude: the transition receipt names the session/process that ran it."""
    proof = instance.get('confirmation') or {}
    ran = receipt.get('executor') or {}
    return ran.get('session_id') == instance['thread_id'] and ran.get('process') == proof.get('process')


def reconcile(ws, aid, thread, generation, evidence=None):
    _, before = registry(ws); a = before['assignments'].get(aid)
    if not a:
        raise AutonomyError('unknown assignment')
    instance = before['instances'][a['session']]
    live = observe_thread(ws, instance['thread_id'], history=True)
    # Read recipient output, never the echoed TASK/user input as acknowledgement.
    marker = 'STARTED assignment_id=' + aid
    ack = any(i.get('type') == 'agentMessage' and marker in i.get('text', '')
              for turn in live.get('turns', []) for i in turn.get('items', []))
    if instance['client'] == 'claude':
        # Claude history is not readable from outside. The executor-bound receipt
        # (session ID + confirmed process of the caller) is the start proof; a
        # relayed STARTED message is recorded as supporting evidence only.
        path = transition_path(ws, aid)
        saved = json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}
        ack = executor_ok(instance, saved)
    facts = git_snapshot(Path(instance['worktree']))
    with state_io.transaction(ws.root):
        _, data = registry(ws); owner(data, thread, generation)
        if data['revision'] != before['revision']:
            raise AutonomyError('assignment changed while observing recipient; retry reconcile')
        if data['assignments'][aid]['state'] in ('started', 'completed'):
            return {'result': data['assignments'][aid]['state'], 'assignment_id': aid}
        if a['state'] == 'reserved':
            # No send intent was ever committed. Ownership may safely transfer;
            # queued/unknown sends can never take this path.
            data['assignments'][aid].update(generation=generation, coordinator=thread)
            persist(ws, data)
            return {'result': 'reserved', 'assignment_id': aid}
        receipt = transition_path(ws, aid)
        prepared = json.loads(receipt.read_text(encoding='utf-8')).get('complete') if receipt.exists() else False
        if ack and prepared and facts['branch'] == a['branch']:
            if evidence:
                data['assignments'][aid]['ack_evidence'] = evidence
                persist(ws, data)
            return record_started(ws, aid)
    return {'result': 'outcome_unknown', 'assignment_id': aid,
            'reason': 'no verified start; reservation retained; do not resend or hand over'}


def transition_path(ws, aid):
    if not re.fullmatch(r'[0-9a-f-]{36}', aid):
        raise AutonomyError('invalid assignment ID')
    return state_io.runtime_dir() / 'transitions' / digest(str(ws.root.resolve())) / (aid + '.json')


def transition(ws, aid, thread):
    """Executed by the assigned module. Writes Git and a technical runtime receipt,
    never coordinator documents. A repeated invocation resumes observed facts.
    """
    _, data = registry(ws); require_enabled(ws, data)
    a = data['assignments'].get(aid)
    if not a or a['state'] not in ('sending', 'queued', 'outcome_unknown', 'started'):
        raise AutonomyError('assignment is not awaiting/continuing execution')
    instance = data['instances'][a['session']]
    executor = None
    if instance['client'] == 'claude':
        # Claude Code exports the session ID and its own PID to Bash; both must be the attached ones.
        if thread != instance['thread_id'] or os.environ.get('CLAUDE_CODE_SESSION_ID') != thread:
            raise AutonomyError('transition belongs to another Claude session')
        try:
            ran = process_identity(int(os.environ.get('CLAUDE_PID') or 0))
        except (ValueError, AutonomyError) as error:
            raise AutonomyError('Claude session process is not observable from the transition') from error
        if ran != (instance.get('confirmation') or {}).get('process'):
            raise AutonomyError('transition runs in another Claude process than the confirmed one')
        if ran['pid'] not in ancestors():
            raise AutonomyError('transition is not a child of the confirmed Claude session process')
        executor = {'session_id': thread, 'process': ran}
    elif thread != instance['thread_id'] or os.environ.get('CODEX_THREAD_ID', thread) != thread:
        raise AutonomyError('transition belongs to another thread')
    directory = Path(instance['worktree']).resolve()
    if Path.cwd().resolve() != directory:
        raise AutonomyError('run transition from the assigned module worktree')
    live = observe_thread(ws, thread)
    proof_errors = compatible(ws, instance, {**live, 'status': {'type': 'idle'}}, {})
    if proof_errors:
        raise AutonomyError('; '.join(proof_errors))
    _, module, _ = runtime.api().wp_context(ws, a['wp'])
    receipt = transition_path(ws, aid)
    with state_io.transaction(receipt.parent):
        fact = git_snapshot(directory)
        if receipt.exists():
            previous = json.loads(receipt.read_text(encoding='utf-8'))
            if previous.get('complete'):
                if fact['branch'] != a['branch']:
                    raise AutonomyError('completed transition branch changed; reconcile explicitly')
                return {'result': 'prepared', 'assignment_id': aid, 'acknowledgement': 'STARTED assignment_id=' + aid}
        if fact['dirty'] or fact['branch'] not in (a['previous_branch'], a['branch']):
            raise AutonomyError('dirty or unexpected branch; retain reservation and reconcile')
        if fact['branch'] == a['previous_branch']:
            if fact['head'] != a['previous_head']:
                raise AutonomyError('previous branch moved since assignment')
            if streams.has_remote(module.repo):
                r = streams.git(directory, 'fetch', 'origin', module.repo.base)
                if r.returncode:
                    detail = re.sub(r'(https?://)[^/@\s]+@', r'\1<redacted>@', r.stderr.strip())
                    raise AutonomyError('cannot fetch current base; transition retained: ' + detail)
            base_ref = streams.base_ref(module.repo)
            resolved = streams.git(directory, 'rev-parse', '--verify', base_ref + '^{commit}')
            if resolved.returncode:
                raise AutonomyError('current base cannot be resolved')
            base = resolved.stdout.strip()
            native = claude_adapter.NATIVE_CONFIG if instance['client'] == 'claude' else (
                '.codex/config.toml', '.codex/rules/pepper-orchestrator.rules')
            changed = streams.git(directory, 'diff', '--name-only', fact['head'], base, '--', *native)
            if changed.returncode or changed.stdout.strip():
                raise AutonomyError('new base changes native client configuration; owner preparation/reconfirmation is required')
            if streams.ref_exists(directory, a['branch']):
                raise AutonomyError('new branch already exists without transition evidence; reconcile')
            state_io.atomic(receipt, json.dumps({'branch': a['branch'], 'base': base, 'complete': False,
                                                 'executor': executor}).encode())
            r = streams.git(directory, 'switch', '-c', a['branch'], base)
            if r.returncode:
                raise AutonomyError('branch transition failed: ' + r.stderr.strip())
        elif not receipt.exists():
            raise AutonomyError('new branch has no transition receipt; reconcile before preparation')
        # Reuse preserves native client rules and only runs environment setup.
        # A failed setup is never rerun
        # blindly: the owner must inspect its effects and explicitly permit retry.
        saved = json.loads(receipt.read_text(encoding='utf-8'))
        if saved.get('setup_started'):
            raise AutonomyError('setup outcome unknown; inspect effects and recover transition explicitly')
        saved['setup_started'] = True
        state_io.atomic(receipt, json.dumps(saved).encode())
        adapter(ws).prepare_reuse(ws, a['wp'], directory)
        if configuration(ws, instance) != instance['confirmation']['configuration']:
            raise AutonomyError('configuration changed during transition; inspect before reconfirming/retrying')
        saved['complete'] = True
        state_io.atomic(receipt, json.dumps(saved).encode())
    return {'result': 'prepared', 'assignment_id': aid, 'acknowledgement': 'STARTED assignment_id=' + aid}


def watch_path(ws):
    return state_io.runtime_dir() / 'watchers' / (digest(str(ws.root.resolve())) + '.json')


def read_watch(ws):
    path = watch_path(ws)
    return json.loads(path.read_text(encoding='utf-8')) if path.exists() else {}


def write_watch(ws, value):
    state_io.atomic(watch_path(ws), (json.dumps(value, ensure_ascii=False, indent=2) + '\n').encode())


def notification_key(plan):
    """Identify coordinator work independently of unrelated worker observations."""
    actions = []
    for action in plan['actions']:
        action = dict(action)
        pr = action.get('pr')
        if pr:
            # GitHub check timestamps/URLs change without changing a delivery decision.
            checks = [{k: check[k] for k in ('__typename', 'name', 'context', 'status',
                       'conclusion', 'state', 'workflowName') if k in check}
                      for check in pr.get('statusCheckRollup') or []]
            action['pr'] = {k: pr[k] for k in ('url', 'state', 'headRefOid', 'mergeCommit',
                           'baseRefName', 'error') if k in pr}
            action['pr']['statusCheckRollup'] = sorted(checks, key=digest)
        actions.append(action)
    errors = [item for item in plan['waiting'] if item.get('kind') == 'observation_error']
    return digest([sorted(actions, key=digest), sorted(errors, key=digest)])


def watch_tick(ws, state, clock=None):
    now = time.time() if clock is None else clock
    _, data = registry(ws)
    if ws.closed or not data['autonomy']['enabled']:
        return {**state, 'stopped': True}, None
    current = data.get('coordinator') or {}
    if current.get('released') or not current.get('thread_id'):
        raise AutonomyError('no active coordinator; resume after ownership recovery')
    owner(data, current['thread_id'], current['generation'])
    floor = data['autonomy'].get('min_wake_seconds') or 0
    last = state.get('last_signal_at')
    if floor and last is not None and now < last + floor:
        # A hard minimum between wakeups: a changed action set cannot bypass it, and no
        # observation is made inside it (each wakeup re-reads the coordinator's context).
        return state, None
    self_check = not is_claude(ws) and not codex_transport.private_mode()
    if self_check and not state.get('self_check_due'):
        state = {**state, 'self_check_due': now + SELF_CHECK_SECONDS}
    due = self_check and now >= state['self_check_due']
    plan = next_actions(ws, now=now)
    key = notification_key(plan)
    # Upgrade an unchanged legacy snapshot without advancing its reminder deadline.
    if 'notification_key' not in state and state.get('fingerprint') == plan['fingerprint']:
        state = {**state, 'notification_key': key}
    signal = state.get('pending')
    if signal:
        # The coordinator consumes the signal explicitly; neither timeout nor an
        # empty queue result proves non-delivery. Keep only the latest observation.
        state['coalesced'] = plan['fingerprint']
        return state, None
    actionable = bool(plan['actions']) or any(w.get('kind') == 'observation_error' for w in plan['waiting'])
    # New coordinator work signals promptly. Worker progress cannot bypass the
    # reminder deadline. Items waiting only on the owner are repeated less often.
    repeat = plan['next_check_seconds'] * (OWNER_REPEAT if all(a['kind'] == 'owner' for a in plan['actions']) else 1)
    if not due and (not actionable or (state.get('notification_key') == key and now < state.get('next_due', 0))):
        return state, None
    live = observe_thread(ws, current['thread_id'])
    if live.get('status', {}).get('type') == 'notLoaded':
        raise AutonomyError('coordinator session is not live; resume after ownership recovery')
    # Claude: a session with a running Monitor reports busy at an empty prompt, and the
    # client queues Monitor lines between turns; the single pending signal is the dedupe.
    if not is_claude(ws) and live.get('status', {}).get('type') != 'idle':
        state['coalesced'] = plan['fingerprint']
        return state, None
    sid = str(uuid.uuid4())
    consume = codex_adapter.shell_join([
        *codex_adapter.python_command(), str(Path(__file__).with_name('orch.py')),
        '--workspace', str(ws.root), 'autonomy', 'consume', '--signal', sid,
        '--coordinator', current['thread_id'], '--generation', str(current['generation'])], ws.config.get('shell'))
    pending = {'id': sid, 'state': 'sending', 'generation': current['generation'], 'thread': current['thread_id']}
    instruction = ''
    if due:
        report_id = state.get('self_check_report') or sid
        state.update(self_check_due=now + SELF_CHECK_SECONDS, self_check_report=report_id)
        pending['self_check'] = report_id
        instruction = (f'\n30-minute self-check {report_id}. After consuming, inspect live facts and act on any eligible work. '
                       'Write a brief status in the owner chat: current package and stage, verified progress, '
                       'stalls, exactly what you are waiting for, and what you launched or can launch. '
                       f'Save the same summary with autonomy self-check --signal {report_id} --report-file FILE '
                       'using this coordinator and generation. Report even when the scheduler is idle.')
    rotate = plan.get('coordinator_rotation') or {}
    if rotate.get('advised'):
        instruction += ('\nSession economy: ' + '; '.join(rotate['reasons']) + '. After this step write the handoff ('
                        + rotate['handoff'] + ') and hand over to a fresh coordinator session.')
    return {**state, 'fingerprint': plan['fingerprint'], 'notification_key': key,
            'next_due': now + repeat, 'pending': pending, 'last_signal_at': now}, (
                f'[{ws.tag}] AUTONOMY signal_id={sid}. Inspect current state, not this stale notification. '
                f'Run: {consume}\n'
                'Control tick: check each active package against its criteria and round budget, handle stalled work, '
                'then decide: accept, accept partially, scoped revise, or launch compatible READY packages yourself. '
                'A tick never opens a research wave beyond the recorded budget. '
                'Reconcile unknown assignments first. Preserve all delivery gates and owner decisions.' + instruction)


def commit_allowed(snapshot, latest):
    """The watcher writes its tick only over the exact state it read. A consume, a self-check record
    or a reset that landed during slow observations is never overwritten by the stale snapshot."""
    return latest == snapshot


def delivered_state(latest, token, signal_id, result):
    """Record the transport outcome on the pending signal of this watcher only."""
    value = copy.deepcopy(latest)
    if value.get('token') == token and (value.get('pending') or {}).get('id') == signal_id:
        value['pending']['state'] = 'queued' if result.get('queued') else 'outcome_unknown'
    return value


def emit(line):
    # One physical line per event: Claude Monitor turns each stdout line into a notification.
    print(' '.join(str(line).split()), flush=True)


def watcher_alive(state):
    proof = state.get('process')
    try:
        return bool(proof) and process_identity(proof['pid']) == proof
    except (AutonomyError, OSError, subprocess.TimeoutExpired):
        return False


def run_watcher(ws, token, stdout=False):
    path = watch_path(ws)
    with state_io.transaction(path.parent):
        state = read_watch(ws)
        if state.get('token') != token:
            raise AutonomyError('watcher replaced before startup')
        mine = process_identity(os.getpid())
        if stdout and watcher_alive(state) and state['process'] != mine and not state.get('stopped'):
            raise AutonomyError('another watcher process is running for this program; stop it or wait for its Monitor to expire')
        state.update(process=mine, stopped=False)
        write_watch(ws, state)
    if stdout:
        emit(f'[{ws.tag}] AUTONOMY watcher started; it prints only actionable signals, observation failures and its stop.')
    while True:
        ws = runtime.api().Workspace(ws.root)
        with state_io.transaction(path.parent):
            state = read_watch(ws)
            if state.get('token') != token:
                return 0
        try:
            updated, message = watch_tick(ws, copy.deepcopy(state))
            updated.pop('error', None)
            # Recheck pause/ownership after slow external observations, before
            # committing the send intent. Never hold state locks during queue.
            with state_io.transaction(ws.root):
                fresh = runtime.api().Workspace(ws.root)
                _, data = registry(fresh)
                if fresh.closed or not data['autonomy']['enabled']:
                    updated['stopped'] = True; message = None
                else:
                    updated['stopped'] = False
                if message:
                    pending = updated['pending']
                    owner(data, pending['thread'], pending['generation'])
                with state_io.transaction(path.parent):
                    latest = read_watch(ws)
                    if latest.get('token') != token:
                        return 0
                    # A consume, self-check record or reset can land while facts are read:
                    # compare the whole snapshot, never resurrect an acknowledged field.
                    if not commit_allowed(state, latest):
                        continue
                    if updated != latest:
                        write_watch(ws, updated)
            if updated.get('stopped'):
                if stdout:
                    emit(f'[{ws.tag}] AUTONOMY watcher stopped: autonomy paused/disabled or program closed.')
                return 0
            if message:
                pending = updated['pending']
                if stdout:
                    emit(message)
                    result = {'queued': True}
                else:
                    result = codex_transport.send(pending['thread'], message, remote=endpoint(ws), wake=True)
                with state_io.transaction(path.parent):
                    latest = read_watch(ws)
                    value = delivered_state(latest, token, pending['id'], result)
                    if value != latest:
                        write_watch(ws, value)
        except (OSError, ValueError, subprocess.TimeoutExpired, codex_transport.TransportError,
                claude_adapter.ClaudeError, AutonomyError) as error:
            # Observability failure is recoverable on resume. Persist technical
            # diagnostics once, without writing program journals or sending TASKs.
            with state_io.transaction(path.parent):
                latest = read_watch(ws)
                if latest.get('token') != token:
                    return 0
                if latest.get('error') != str(error):
                    latest['error'] = str(error); write_watch(ws, latest)
                    if stdout:  # Failure must not look like silence.
                        emit(f'[{ws.tag}] AUTONOMY observation error: {error}')
        time.sleep(5)


def start_watcher(ws):
    path = watch_path(ws)
    if not is_claude(ws) and codex_transport.private_mode():
        # Private STDIO cannot be shared with a detached CLI. The explicit owner
        # drives watch_tick in-process; no new endpoint or model poll is created.
        with state_io.transaction(path.parent):
            previous = read_watch(ws)
            state = {**previous, 'mode': 'private-owner', 'stopped': False}
            if state != previous:
                write_watch(ws, state)
        return {'watcher': 'private-owner', 'mode': 'in-process'}
    if is_claude(ws):
        # Claude: the coordinator itself runs the watcher under its Monitor tool,
        # so lines wake that same session. No detached process is created here.
        with state_io.transaction(path.parent):
            previous = read_watch(ws)
            current = (registry(ws)[1].get('coordinator') or {})
            bound = {'thread': current.get('thread_id'), 'generation': current.get('generation')}
            # Monitor lines reach only the session that runs it: a watcher of another
            # coordinator generation is replaced, never reused.
            if watcher_alive(previous) and not previous.get('stopped') and previous.get('coordinator') == bound:
                return {'result': 'watching', 'watcher': previous}
            token = str(uuid.uuid4())
            write_watch(ws, {**previous, 'token': token, 'process': None, 'stopped': False, 'coordinator': bound})
        command = codex_adapter.shell_join([*codex_adapter.python_command(), str(Path(__file__).with_name('orch.py')),
                                            '--workspace', str(ws.root), 'autonomy', 'watch', '--token', token,
                                            '--stdout'], ws.config.get('shell'))
        return {'result': 'monitor_required', 'token': token, 'command': command,
                'next': 'Start exactly one Monitor with this command and timeout_ms 1800000; on its expiry notice '
                        'run autonomy resume again and start the returned command. Do not run it with Bash.'}
    with state_io.transaction(path.parent):
        previous = read_watch(ws)
        proof = previous.get('process') or previous.get('starting_process')
        if proof and not previous.get('stopped'):
            try:
                if process_identity(proof['pid']) == proof:
                    return {'result': 'watching', 'watcher': previous}
            except AutonomyError:
                pass
        token = str(uuid.uuid4())
        # Preserve in-flight signals across process death. A new watcher never
        # treats a crash or a timeout as permission to send a duplicate wakeup.
        value = {**previous, 'token': token, 'process': None, 'starting_process': process_identity(os.getpid()), 'stopped': False}
        write_watch(ws, value)
        command = [sys.executable, str(Path(__file__).with_name('orch.py')), '--workspace', str(ws.root),
                   'autonomy', 'watch', '--token', token]
        options = {'start_new_session': True} if os.name != 'nt' else {'creationflags': subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP}
        with open(os.devnull, 'w') as output:
            child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=output, stderr=output, **options)
        return {'result': 'watcher_started', 'pid': child.pid, 'token': token}


def cmd_next(args):
    ws = runtime.workspace(args)
    result = public_plan(next_actions(ws))
    if args.json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
    else:
        for action in result['actions']:
            print(json.dumps(action, ensure_ascii=False))
        for item in result['waiting']:
            print('WAIT ' + json.dumps(item, ensure_ascii=False))
    return 0


def blocked_reasons(ws, plan, wp):
    """Why this package cannot be dispatched now: its own reasons only, not those of other packages (#53)."""
    reasons = []
    for item in plan['waiting']:
        if item.get('wp') == wp:
            reasons += item['reasons']
            reasons += [f'{key}: {"; ".join(why)}' for key, why in (item.get('sessions') or {}).items()]
    reasons += [f'{a["kind"]}: {a.get("reason") or a.get("required") or "see next --json"}'
                for a in plan['actions'] if a.get('wp') == wp]
    status = ws.wp_rows().get(wp, {}).get('status')
    return reasons or [f'{wp} is {status or "unknown"}']


def cmd_dispatch(args):
    ws = runtime.workspace(args)
    plan = next_actions(ws)
    chosen = next((a for a in plan['actions'] if a.get('wp') == args.wp and a['kind'] in ('dispatch', 'owner', 'launch')), None)
    if chosen and chosen['kind'] == 'launch' and not args.dry_run:
        result = launch_local(ws, args.wp, args.coordinator, args.generation,
                              getattr(args, 'cli', None), getattr(args, 'model', None),
                              getattr(args, 'effort', None), getattr(args, 'reason', None))
    elif args.dry_run:
        result = {'result': 'reuse_candidate' if chosen and chosen['kind'] == 'dispatch' else 'needs_new_session' if chosen else 'blocked',
                  'wp': args.wp, 'candidate': chosen, 'plan': public_plan(plan)}
        if not chosen:
            result['reasons'] = blocked_reasons(ws, plan, args.wp)
    elif not chosen or chosen['kind'] != 'dispatch':
        result = {'result': 'needs_new_session' if chosen else 'blocked', 'wp': args.wp,
                  'candidate': chosen, 'plan': public_plan(plan)}
        if not chosen:
            result['reasons'] = blocked_reasons(ws, plan, args.wp)
    else:
        result = reserve(ws, args.wp, args.coordinator, args.generation, plan)
        if result['result'] == 'assigned':
            result = send_assignment(ws, result['assignment_id'], args.coordinator, args.generation)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result['result'] in ('reuse_candidate', 'assigned', 'queued', 'started', 'send_required') else 2


def consume(ws, signal, coordinator, generation, evidence=None):
    """Consume once, then recompute; shared by CLI and private native tools."""
    with state_io.transaction(ws.root):
        _, data = registry(ws); owner(data, coordinator, generation)
        with state_io.transaction(watch_path(ws).parent):
            state = read_watch(ws)
            pending = state.get('pending') or {}
            if pending.get('id') != signal:
                raise AutonomyError('signal is missing, consumed or belongs to an old coordinator')
            if pending.get('generation') != generation and not evidence:
                raise AutonomyError('old-coordinator signal requires explicit reconciliation evidence')
            state.update(pending=None, last_consumed=signal)
            if evidence:
                state['signal_reconciliation'] = evidence
            write_watch(ws, state)
    fresh = runtime.api().Workspace(ws.root)
    if not data['autonomy']['enabled'] or fresh.closed:
        return {'enabled': False, 'actions': []}
    result = public_plan(next_actions(fresh))
    if state.get('self_check_report'):
        result['self_check'] = state['self_check_report']
    return result


def reset_self_check(ws):
    with state_io.transaction(watch_path(ws).parent):
        state = read_watch(ws)
        if 'self_check_due' in state:
            state.pop('self_check_due')
            state.pop('self_check_report', None)
            write_watch(ws, state)


def record_self_check(ws, args):
    if not args.report_file:
        raise AutonomyError('self-check requires --report-file containing the owner-facing summary')
    report = ' '.join(Path(args.report_file).read_text(encoding='utf-8').split())
    if not report or len(report) > 2000:
        raise AutonomyError('self-check summary must contain 1 to 2000 characters')
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        _, data = registry(fresh); owner(data, args.coordinator, args.generation); require_enabled(fresh, data)
        with state_io.transaction(watch_path(ws).parent):
            state = read_watch(ws)
            if not args.signal or state.get('self_check_report') != args.signal:
                raise AutonomyError('no outstanding self-check with this ID')
            evidence = 'autonomy self-check ' + args.signal
            if evidence not in fresh.status.read_text(encoding='utf-8'):
                fresh.journal(report, evidence=evidence)
            state.pop('self_check_report')
            write_watch(ws, state)
    return {'result': 'recorded', 'self_check': args.signal}



def reconcile_launch(ws, wp, coordinator, generation, evidence, role="implement"):
    _, data = registry(ws)
    owner(data, coordinator, generation)
    collection = 'reviews' if role == 'review' else 'launches'
    launch = data[collection].get(wp)
    if not launch or not evidence:
        raise AutonomyError('reconcile-launch requires a recorded --wp and --evidence')
    tid = launch.get('thread_id')
    if not tid:
        return {'result': 'owner_required', 'launch': launch,
                'next': 'Inspect the owning runtime thread list and the launch process. Keep this reservation until the creation outcome is established.'}
    if launch.get('client') == 'claude':
        if not claude_worker.receipt(ws.root, launch['request_id']):
            return {'result': 'owner_required', 'launch': launch,
                    'next': 'No terminal Claude receipt. Inspect the original CLI process/session before recovery.'}
        turn_id = tid
    else:
        live = observe_thread(ws, tid, history=True)
        matching = [turn for turn in live.get('turns', []) if turn.get('id') == launch.get('turn_id') or
                    launch['request_id'] in json.dumps(turn, ensure_ascii=False)]
        if len(matching) != 1:
            return {'result': 'owner_required', 'launch': launch,
                    'next': 'Read this thread and identify the assignment turn. The reservation still holds.'}
        turn_id = matching[0]['id']
    with state_io.transaction(ws.root):
        _, current = registry(ws); owner(current, coordinator, generation)
        if current[collection].get(wp) != launch:
            raise AutonomyError('launch changed during observation; inspect again')
        current[collection][wp].update(state='started', turn_id=turn_id,
                                      generation=generation, coordinator=coordinator, recovery_evidence=evidence)
        persist(ws, current)
        if role == 'implement' and ws.wp_rows()[wp]['status'] == 'DISPATCHING':
            runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status',
                                  text='IN_PROGRESS', quiet=True, evidence=evidence))
    return {'result': 'reconciled', 'wp': wp, 'thread_id': tid, 'turn_id': turn_id,
            'next': 'Run next --json and inspect the actual result before acceptance.'}


def worker_config(ws):
    """The owner-approved worker settings: `claude:` for a Claude Code coordinator (0.20.0), `codex:` otherwise."""
    return ws.config.get('claude' if is_claude(ws) else 'codex') or {}


def local_roles(ws):
    """Worker CLIs the coordinator may start itself; None when it may not."""
    if not is_claude(ws) and codex_transport.private_mode():
        return None
    return worker_config(ws).get('agent_cli')


def selection(ws, role, meta, cli=None, model=None, effort=None, reason=None):
    config = worker_config(ws)
    allowed = local_roles(ws)
    if not allowed:
        return {'client': 'codex', 'role': role, 'model': meta.get('model'), 'effort': meta.get('effort'),
                'reason': 'existing Codex assignment'}
    cli = cli or config[role + '_cli']
    if cli not in allowed:
        raise AutonomyError(f'{cli} is outside the owner-approved worker CLI list')
    if not model or not effort or not reason or not reason.strip():
        raise AutonomyError('select --model, --effort and --reason for this assignment')
    errors = (codex_adapter.model_errors('assignment', model, effort) if cli == 'codex'
              else streams.model_errors('assignment', model, None, 'claude'))
    if cli == 'claude':
        if effort not in ('low', 'medium', 'high', 'xhigh', 'max'):
            errors.append('unsupported Claude CLI effort')
        claude_worker.preflight(ws)
    if errors:
        raise AutonomyError('; '.join(errors))
    return {'client': cli, 'role': role, 'model': model, 'effort': effort, 'reason': reason.strip()}


VERDICT = re.compile(r'\b(READY|QUESTION|ACCEPTED|ACCEPT|REVISE|BLOCKED|FAILED)\b')
RESULT_TEXT_LIMIT = 4000


def group_alive(pid):
    """True while the process group that a launch wrapper led still has a live member (POSIX)."""
    if os.name == 'nt':
        return False
    try:
        os.killpg(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def external_result(run):
    """Terminal fact of a registered external process (`codex exec`, `claude -p`, a wrapper).

    None while the recorded process lives. After it exits, the first non-empty line of its result
    file carries the status; an empty or missing file is a run that died without a result. An
    unobservable process is an observation error, never an exit."""
    exit_file = run.get('exit_file')
    if not (exit_file and Path(exit_file).is_file()):  # The launch wrapper records the end itself.
        observation = process_observation(run.get('process'))
        if observation['state'] == 'live':
            return None
        if observation['state'] != 'exited':
            raise AutonomyError('external run process is not observable: ' + observation.get('reason', 'unknown'))
        if run.get('launched_by') == 'autonomy' and group_alive(run['process']['pid']):
            return None  # The wrapper is gone without exit.json, but the CLI it started still runs.
    path = Path(run['result_file'])
    try:
        text = path.read_text(encoding='utf-8', errors='replace') if path.is_file() else ''
        ended = path.stat().st_mtime if path.is_file() else None
    except OSError as error:
        raise AutonomyError(f'cannot read the result file {path}: {error}') from error
    if not text.strip():
        return {'status': 'failed', 'verdict': 'DEAD', 'text': 'the process exited without a result',
                'digest': digest(['dead', run.get('request_id')]), 'ended_at': ended}
    first = next(line for line in text.splitlines() if line.strip()).strip()
    found = VERDICT.search(first.upper())
    verdict = {'ACCEPT': 'ACCEPTED'}.get(found.group(1), found.group(1)) if found else 'UNKNOWN'
    return {'status': 'failed' if verdict == 'FAILED' else 'completed', 'verdict': verdict,
            'first_line': first[:300], 'text': text[:RESULT_TEXT_LIMIT],
            'digest': hashlib.sha256(text.encode('utf-8')).hexdigest(), 'ended_at': ended}


def run_finished(ws, run):
    """A previous run of the same role may be replaced only after its end is a fact."""
    if not run or run.get('state') in ('stopped', 'retired'):
        return True
    if run.get('state') != 'started':
        return False
    try:
        return bool(local_result(ws, run))
    except (OSError, ValueError, codex_transport.TransportError, AutonomyError):
        return False


def run_summary(run):
    return {k: run.get(k) for k in ('role', 'round', 'client', 'model', 'effort', 'request_id', 'session_id',
                                    'result_file', 'state', 'started_at') if run.get(k) is not None} | (
        {'pid': run['process']['pid']} if run.get('process') else {})


def review_result(ws, run):
    """True when this review run left a verdict or rated findings, whether it was stopped afterwards or not.
    Any other ending (a usage limit, BLOCKED, a question) is no review: another reviewer may take the round."""
    try:
        text = (local_result(ws, run) or {}).get('text') or ''
    except (OSError, ValueError, codex_transport.TransportError, AutonomyError):
        return False
    first = VERDICT.search(next((line for line in text.splitlines() if line.strip()), '').upper())
    return bool(first and first.group(1) in ('ACCEPT', 'ACCEPTED', 'REVISE') or review_policy.BLOCK.search(text))


def register_run(ws, args):
    """Record a run the coordinator started outside the plugin (0.19.0). The plugin then observes it
    like its own launches: question, death without a result, completion, stall and stop."""
    ws.require_open('register-run')
    role = args.role or 'implement'
    if not args.wp or not args.round or args.round < 1:
        raise AutonomyError('register-run requires --wp and --round N (1 or more)')
    if not args.cli or not args.model:
        raise AutonomyError('register-run requires --cli and --model of the process actually started')
    if not args.result_file:
        raise AutonomyError('register-run requires --result-file, the file the process writes its final message to')
    for value in (args.model, args.effort):
        if value is not None and not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._/\[\]-]*', str(value)):
            raise AutonomyError(f'invalid model or effort: {value!r}')
    row, module, meta = runtime.api().wp_context(ws, args.wp)
    allowed = ('REVIEW',) if role == 'review' else ('READY', 'DISPATCHING', 'IN_PROGRESS', 'REVISE')
    if row['status'] not in allowed:
        raise AutonomyError(f'{args.wp} is {row["status"]}: a {role} run is registered while the package is '
                            + ' or '.join(allowed) + (' (run review-start first)' if role == 'review' else ''))
    if role == 'review' and not re.fullmatch(r'[0-9a-f]{40}', args.head or ''):
        raise AutonomyError('a review run needs the full --head SHA it reviews')
    if role == 'review':
        now = review_policy.current_round(review_policy.entry_of(ws, args.wp))
        if not now or not args.head.startswith(now['sha']):
            raise AutonomyError(f'no open review round of {args.wp} at this head: run orch.py review-start {args.wp} first')
        if now['number'] != args.round:
            raise AutonomyError(f'the open review round of {args.wp} is {now["number"]}, not {args.round}')
        _, known = registry(ws)
        done = [run for run in [known['reviews'].get(args.wp), *known.get('retired_reviews', [])]
                if run and run.get('wp') == args.wp and run.get('head') == args.head
                and run.get('round') == args.round and review_result(ws, run)]
        if done and (not args.session_id or args.session_id not in [run.get('session_id') for run in done]):
            raise AutonomyError(f'round {args.round} of {args.wp} has a review result: close it with orch.py review-finish. An '
                                'incomplete result goes back to the same reviewer session (--session-id), not to another one')
    process = process_identity(args.pid)
    result_file = Path(args.result_file).expanduser().resolve()
    collection = 'reviews' if role == 'review' else 'launches'
    _, before = registry(ws)
    previous = before[collection].get(args.wp)
    if previous and not run_finished(ws, previous):
        raise AutonomyError(f'the previous {role} run of {args.wp} has not ended; stop it with autonomy stop '
                            'or reconcile it before registering another writer')
    if role == 'review' and args.session_id:
        used = {r.get('session_id') for r in [previous, *before.get('retired_reviews', [])] if r and r.get('wp') == args.wp}
        if args.session_id in used and not done:
            raise AutonomyError('a review round runs in a new session: this session already reviewed '
                                f'{args.wp}; start a fresh one with the delta and the previous findings')
    request = str(uuid.uuid4())
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        _, data = registry(fresh)
        owner(data, args.coordinator, args.generation)
        if data[collection].get(args.wp) != previous or fresh.wp_rows()[args.wp]['status'] != row['status']:
            raise AutonomyError('the package or its run changed during registration; inspect next --json')
        if previous:
            data.setdefault('retired_' + collection, []).append({**previous, 'state': previous.get('state')})
        record = {'origin': 'external', 'role': role, 'round': args.round, 'client': args.cli, 'model': args.model,
                  'effort': args.effort, 'reason': args.reason, 'request_id': request, 'thread_id': request,
                  'turn_id': request, 'session_id': args.session_id, 'state': 'started', 'wp': args.wp,
                  'process': process, 'result_file': str(result_file), 'started_at': time.time(),
                  'generation': args.generation, 'coordinator': args.coordinator}
        if role == 'review':
            record['head'] = args.head
            if args.since:
                record['since'] = args.since
        data[collection][args.wp] = record
        persist(fresh, data)
        fresh.journal(f'{args.wp}: {role} round {args.round} via {args.cli} {args.model}'
                      + (f' {args.effort}' if args.effort else '') + f' (external pid {process["pid"]})',
                      wp=args.wp, evidence=request)
        if role == 'implement' and row['status'] in ('READY', 'DISPATCHING'):
            runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=args.wp, column='status',
                                                    text='IN_PROGRESS', quiet=True, evidence='external run ' + request))
    rows = runtime.api().Workspace(ws.root).wp_rows()
    live = session_policy.live_sessions(ws, registry(ws)[1], rows, time.time())
    result = {'result': 'registered', 'wp': args.wp, 'role': role, 'request_id': request, 'live_sessions': live}
    if live['total'] > live['limit']:
        result['warning'] = (f'{live["total"]} live sessions exceed session_policy.max_live {live["limit"]}: '
                             'start nothing new until some end')
    return result


def stop_run(ws, args):
    """Stop a recorded run by its saved PID and start time only; never by a name pattern."""
    role = args.role or 'implement'
    collection = 'reviews' if role == 'review' else 'launches'
    if not args.evidence:
        raise AutonomyError('stop requires --evidence: why the run is stopped')
    _, data = registry(ws)
    owner(data, args.coordinator, args.generation)
    run = data[collection].get(args.wp or '')
    if not run or not run.get('process'):
        raise AutonomyError('no recorded process for this run: stop it in its own client and reconcile')
    if args.round and run.get('round') and int(run['round']) != args.round:
        raise AutonomyError(f'the recorded {role} run of {args.wp} is round {run["round"]}, not {args.round}')
    proof = run['process']
    observation = process_observation(proof)
    if observation['state'] == 'unavailable':
        raise AutonomyError('the process cannot be observed; nothing was signalled: ' + observation['reason'])
    signalled = []
    if observation['state'] == 'live':
        pid = proof['pid']
        group = None
        if os.name != 'nt':
            try:
                group = os.getpgid(pid) if os.getpgid(pid) == pid else None
            except ProcessLookupError:
                group = None
        for sig in ((signal.SIGTERM,) if os.name == 'nt' else (signal.SIGTERM, signal.SIGKILL)):
            # Recheck the identity before every signal: a reused PID is never signalled.
            if process_observation(proof)['state'] != 'live':
                break
            try:
                if os.name == 'nt':
                    # TerminateProcess ends one process; the CLI under a launch wrapper would keep running
                    # and holding the worktree. taskkill /T ends the recorded process and its children.
                    tree = subprocess.run(['taskkill', '/T', '/F', '/PID', str(pid)], capture_output=True)
                    if tree.returncode:
                        os.kill(pid, sig)
                    signalled.append('taskkill /T' if not tree.returncode else sig.name)
                else:
                    os.killpg(group, sig) if group else os.kill(pid, sig)
                    signalled.append(sig.name + (' (group)' if group else ''))
            except (ProcessLookupError, OSError):
                break
            deadline = time.time() + (args.grace if args.grace is not None else 10)
            while time.time() < deadline and process_observation(proof)['state'] == 'live':
                time.sleep(0.2)
        if process_observation(proof)['state'] == 'live':
            raise AutonomyError('the process did not exit after SIGTERM and SIGKILL; the run stays recorded')
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        _, current = registry(fresh); owner(current, args.coordinator, args.generation)
        if current[collection].get(args.wp, {}).get('request_id') != run['request_id']:
            raise AutonomyError('the run changed while it was stopped; inspect next --json')
        current[collection][args.wp].update(state='stopped', stopped_at=time.time(), stop_evidence=args.evidence)
        persist(fresh, current)
        fresh.journal(f'{args.wp}: {role} run stopped' + (f' ({", ".join(signalled)})' if signalled else ' (already exited)'),
                      wp=args.wp, evidence=args.evidence)
    return {'result': 'stopped', 'wp': args.wp, 'role': role, 'signals': signalled,
            'was': observation['state'], 'request_id': run['request_id']}


def ack_result(ws, args):
    """Mark the current terminal result of a run as handled: it is not raised again until it changes
    or the package moves to another status. Survives watcher and session restarts."""
    role = args.role or 'implement'
    if not args.evidence:
        raise AutonomyError('ack requires --evidence: what was done with the result')
    _, data = registry(ws)
    run = data['reviews' if role == 'review' else 'launches'].get(args.wp or '')
    if not run or run.get('state') != 'started':
        raise AutonomyError('no started run to acknowledge')
    result = local_result(ws, run)
    if not result:
        raise AutonomyError('the run has no terminal result yet')
    status = ws.wp_rows()[args.wp]['status']
    with state_io.transaction(ws.root):
        _, current = registry(ws); owner(current, args.coordinator, args.generation)
        current['handled'][run['request_id']] = {'digest': result.get('digest') or digest(result), 'status': status,
                                                 'evidence': args.evidence, 'at': time.time(), 'wp': args.wp}
        persist(ws, current)
    return {'result': 'acknowledged', 'wp': args.wp, 'role': role, 'request_id': run['request_id']}


def subagent(ws, args):
    """Declare the coordinator's own subagents for session_policy.max_live (the plugin cannot see them)."""
    now = time.time()
    with state_io.transaction(ws.root):
        _, data = registry(ws)
        data['subagents'] = session_policy.live_subagents(data, now)
        if args.subagent_action == 'start':
            if args.role not in session_policy.ROLE_DEFAULTS:
                raise AutonomyError('subagent start requires --role ' + '|'.join(session_policy.ROLE_DEFAULTS))
            rows = runtime.api().Workspace(ws.root).wp_rows()
            live = session_policy.live_sessions(ws, data, rows, now)
            if live['free'] <= 0 and not args.force:
                raise AutonomyError(f'{live["total"]} live sessions reach session_policy.max_live {live["limit"]}: '
                                    'wait for one to end (or pass --force with a reason in the journal)')
            sid = str(uuid.uuid4())[:8]
            data['subagents'][sid] = {'role': args.role, 'started_at': now, 'label': args.reason}
            result = {'result': 'started', 'id': sid, 'model': session_policy.roles(ws.config)[args.role]}
        else:
            if not args.id or args.id not in data['subagents']:
                raise AutonomyError('subagent end requires a live --id')
            data['subagents'].pop(args.id)
            result = {'result': 'ended', 'id': args.id}
        persist(ws, data)
    return result


def local_result(ws, run):
    if run.get('origin') == 'external':
        return external_result(run)
    if run['client'] == 'claude':
        result = claude_worker.receipt(ws.root, run['request_id'])
        if not result and process_observation(run.get('process')).get('state') != 'live':
            raise AutonomyError('Claude worker has no terminal receipt; reconcile its original session')
        return result
    live = observe_thread(ws, run['thread_id'], history=True)
    turn = next((item for item in live.get('turns', []) if item['id'] == run['turn_id']), {})
    if turn.get('status') not in ('completed', 'failed', 'interrupted'):
        return None
    return {'status': turn['status'], 'text': '\n'.join(
        item.get('text', '') for item in turn.get('items', []) if item['type'] == 'agentMessage')}


def start_codex(ws, api, module, directory, run):
    flags = codex_adapter.descriptor(ws, module.id, module)['argv']
    config = ws.config['codex']
    native_config = {flags[i + 1].split('=', 1)[0]: json.loads(flags[i + 1].split('=', 1)[1])
                     for i, flag in enumerate(flags) if flag == '-c'}
    sandbox = config['sandbox_mode']
    if run['role'] == 'review' and not codex_adapter.yolo(config):
        sandbox = 'read-only'
    if run['effort']:
        native_config['model_reasoning_effort'] = run['effort']
    result = api.call('thread/start', {'cwd': str(directory), 'config': native_config, 'sandbox': sandbox,
                      'approvalPolicy': config['approval_policy'],
                      **({'model': run['model']} if run['model'] else {})})
    expected = {'read-only': 'readOnly', 'workspace-write': 'workspaceWrite', 'danger-full-access': 'dangerFullAccess'}[sandbox]
    if local_roles(ws) and ((result.get('sandbox') or {}).get('type') != expected
                            or result.get('approvalPolicy') != config['approval_policy']):
        raise AutonomyError('Codex App Server returned a different sandbox or approval policy; no task sent')
    if run['model'] and result.get('model', run['model']) != run['model']:
        raise AutonomyError('Codex App Server substituted a different model; no task sent')
    if run['effort'] and result.get('reasoningEffort', run['effort']) != run['effort']:
        raise AutonomyError('Codex App Server substituted a different reasoning effort; no task sent')
    return result['thread']['id']


def start_codex_turn(api, tid, prompt, effort):
    return api.call('turn/start', {'threadId': tid, 'input': [{'type': 'text', 'text': prompt}],
                    **({'effort': effort} if effort else {})})['turn']['id']


def launch_local(ws, wp, coordinator, generation, cli=None, model=None, effort=None, reason=None, revision=None,
                 session=None):
    """Reserve before external side effects. An uncertain launch is never retried."""
    claude = is_claude(ws)
    if (not claude and codex_transport.private_mode()) or ws.config.get('continuation') != 'auto':
        raise AutonomyError('automatic local launch requires continuation: auto')
    if claude and not local_roles(ws):
        raise AutonomyError('a Claude Code coordinator launches workers after the owner approves them: '
                            'autonomy configure-local --agent-cli ... --evidence "..."')
    plan = next_actions(ws)
    kinds = ('revise', 'continue_answered') if revision else ('launch', 'continue_research')
    action = next((a for a in plan['actions'] if a.get('wp') == wp and a['kind'] in kinds), None)
    if not action:
        raise AutonomyError('launch blocked; inspect next --json and reconcile existing launches')
    answered = action['kind'] == 'continue_answered'
    if answered and runtime.api().acceptance.digest(revision.strip()) != action['answer_digest']:
        raise AutonomyError(f'the worker waits for the recorded answer: pass --revision-file {action["answer"]} '
                            'unchanged, or record another one with orch.py answer')
    row, module, meta = runtime.api().wp_context(ws, wp)
    is_research = meta.get('execution') == 'research'
    run = selection(ws, 'implement', meta, cli, model, effort, reason)
    if not claude:
        codex_adapter.require_live_policy(ws, coordinator)
        config = ws.config.get('codex') or {}
        if not config.get('sandbox_mode') or not config.get('approval_policy'):
            raise AutonomyError('record effective coordinator sandbox_mode and approval_policy in orch.yaml, then run settings all')
        runtime.check_capabilities(ws)
        codex_adapter.descriptor(ws, module.id, module)  # Validate explicit permissions before reserving.
    else:
        exec_worker.cli_path(run['client'])  # The CLI must exist before anything is reserved.
    request = str(uuid.uuid4())
    _, snapshot = registry(ws)
    reviewer = snapshot['reviews'].get(wp)
    if revision and reviewer and (reviewer.get('state') != 'started' or not local_result(ws, reviewer)):
        raise AutonomyError('confirm the preceding independent reviewer finished before assigning revisions')
    resume = None
    prior = snapshot['launches'].get(wp)
    if revision and prior and session != 'fresh' and (prior.get('origin') != 'external'
                                                      or prior.get('launched_by') == 'autonomy'):
        advice = session_policy.resume_advice(ws, snapshot, wp, prior, time.time())
        wanted = session == 'resume' or advice['mode'] == 'resume'
        same = prior.get('client', 'codex') == run['client'] and prior.get('model') == run['model']
        if wanted and same and session_policy.run_session(prior):
            # The cache is warm and the worker is the same: continue its session, not a new one.
            resume = session_policy.run_session(prior)
        elif session == 'resume':
            raise AutonomyError('resume needs the same CLI and model as the previous round and a known session')
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        _, data = registry(fresh)
        require_enabled(fresh, data); owner(data, coordinator, generation)
        previous = data['launches'].get(wp)
        if bool(previous) != bool(revision) or runtime.state_version(fresh) != plan['state_version'] or data['revision'] != plan['registry_revision']:
            raise AutonomyError('state changed or launch already exists; inspect next --json')
        record = data.get('research', {}).get(wp)
        module_research = is_research and research.module_executor(record)
        if not is_research or module_research:
            problems, wanted, _, _, _ = runtime.api().dispatch_problems(
                fresh, wp, revision='answer' if answered else bool(revision))
            if problems:
                raise AutonomyError('; '.join(problems))
            for lock in wanted:
                if runtime.api().acquire(fresh, module.repo, lock, wp, 'automatic local launch'):
                    raise AutonomyError('lock changed during launch')
        if is_research and not answered:  # An answered worker continues the collection it started.
            data['research'][wp] = research.start_module(fresh, record, wp, request)
        if previous:
            data.setdefault('retired_launches', []).append(previous)
            key = previous.get('client', 'codex') + ':' + previous['thread_id']
            if key in data['instances']:
                data['instances'][key]['state'] = 'stopped'
            if wp in data['reviews']:
                data.setdefault('retired_reviews', []).append(data['reviews'].pop(wp))
        data['launches'][wp] = {**run, 'request_id': request, 'state': 'preparing', 'wp': wp,
                                'generation': generation, 'coordinator': coordinator, 'started_at': time.time(),
                                'round': (previous.get('round') or 1 if answered else
                                          session_policy.next_round(data, wp, previous)) if previous else 1,
                                'session_id': resume or (request if run['client'] == 'claude' else None),
                                **({'resume_session': resume} if resume else {})}
        fresh.journal(f"{wp}: implement via {run['client']} {run['model']} {run['effort']} ({run['reason']})",
                      wp=wp, evidence=request)
        persist(fresh, data)
        runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status',
                                                text='DISPATCHING', quiet=True, evidence='launch ' + request))
    # Preparation failure remains visible and reserved for explicit reconciliation.
    directory = module.repo.local if is_research and not module_research else Path(codex_adapter.prepare(ws, wp))
    prompt = (f'Read {ws.wp_path(row["wp"])} and both project instruction files. '
              f'Assignment {request}. ')
    if is_research:
        prompt += ('Perform the research package, resume from its saved reports, and return evidence and acceptance results. '
                   'Preserve source scope and honor explicitly authorized testbed operations. The coordinator saves the report and accepts it.')
    else:
        prompt += ('Implement this work package in the current worktree. Return READY with PR URL, exact head and test evidence. '
                   'The coordinator handles review and delivery.')
        if claude:
            prompt += (' Start your final message with one line: READY <PR URL> <full head SHA>, or QUESTION: <one '
                       'question for the coordinator>, or BLOCKED: <reason>.')
    if answered:
        prompt += f' You asked the coordinator a question. Continue with this answer:\n{revision}\n'
    elif revision:
        prompt += f' Address these findings from the previous review:\n{revision}\n'
    prompt += (' Do not edit the program workspace. Follow the package paths and locks. '
               'Never push to base, merge, deploy, write to databases or change permissions.')
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        _, data = registry(fresh)
        require_enabled(fresh, data); owner(data, coordinator, generation)
    return spawn_run(ws, wp, module, run, request, directory, prompt, coordinator, generation)


def data_resume(ws, collection, wp):
    return (registry(ws)[1][collection].get(wp) or {}).get('resume_session')


def spawn_run(ws, wp, module, run, request, directory, prompt, coordinator, generation):
    role = run['role']
    collection = 'launches' if role == 'implement' else 'reviews'

    def record_thread(tid):
        with state_io.transaction(ws.root):
            fresh = runtime.api().Workspace(ws.root)
            _, data = registry(fresh); owner(data, coordinator, generation); require_enabled(fresh, data)
            record = data[collection][wp]
            if record['request_id'] != request or record['state'] != 'preparing':
                raise AutonomyError('launch reservation changed before delivery')
            record.update(state='sending', thread_id=tid, worktree=str(directory))
            record.setdefault('session_id', None)
            record['session_id'] = record['session_id'] or tid
            if role == 'implement':
                key = run['client'] + ':' + tid
                _, _, meta = runtime.api().wp_context(ws, wp)
                data['instances'][key] = {'key': key, 'client': run['client'], 'thread_id': tid, 'wp': wp,
                                         'module': module.id, 'worktree': str(directory), 'branch': meta['branch'],
                                         'local_worker': run['client'] == 'claude', 'state': 'running',
                                         'history': [wp], 'assignment_id': None}
                data['sessions'][wp] = {**data['instances'][key], 'program': ws.config['program']}
            persist(ws, data)
            return record

    process = None
    if is_claude(ws):
        # A Claude Code coordinator has no App Server: codex exec or claude -p in its own process group,
        # resolved like a registered external run (process identity, result file, exit file).
        tid = turn_id = request
        record = record_thread(tid)
        worker, result_file, exit_file = exec_worker.start(ws, module, {**run, **record}, prompt, directory)
        try:
            process = process_identity(worker.pid)
        except AutonomyError:
            if not exit_file.is_file():
                raise
        with state_io.transaction(ws.root):
            _, data = registry(ws); owner(data, coordinator, generation)
            data[collection][wp].update(state='started', turn_id=turn_id, process=process, origin='external',
                                        launched_by='autonomy', result_file=str(result_file),
                                        exit_file=str(exit_file), pid=worker.pid, started_at=time.time(),
                                        # codex exec names its own session; only claude -p keeps the request id.
                                        **({'session_id': None} if run['client'] == 'codex' else {}))
            persist(ws, data)
            if role == 'implement':
                runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status',
                                                        text='IN_PROGRESS', quiet=True, evidence='exec ' + request))
        return {'result': 'started', 'wp': wp, 'client': run['client'], 'thread_id': tid, 'turn_id': turn_id,
                'request_id': request, 'pid': worker.pid, 'result_file': str(result_file)}
    if run['client'] == 'claude':
        tid = turn_id = request
        record = record_thread(tid)
        worker = claude_worker.start(ws, module, record, prompt)
        if worker.poll() is None:
            try:
                process = process_identity(worker.pid)
            except AutonomyError:
                if not claude_worker.receipt(ws.root, request):
                    raise
    else:
        with codex_transport.server(shared=True, remote=endpoint(ws)) as api:
            resume = data_resume(ws, collection, wp)
            if resume:
                # Same worker, warm cache: subscribe to the loaded thread; its validated
                # sandbox and approval policy are those of the original start.
                api.call('thread/resume', {'threadId': resume, 'excludeTurns': True})
                tid = resume
            else:
                tid = start_codex(ws, api, module, directory, run)
            record_thread(tid)
            turn_id = start_codex_turn(api, tid, prompt, run['effort'])
    with state_io.transaction(ws.root):
        _, data = registry(ws); owner(data, coordinator, generation)
        data[collection][wp].update(state='started', turn_id=turn_id, process=process)
        persist(ws, data)
        if role == 'implement':
            runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status',
                                                    text='IN_PROGRESS', quiet=True, evidence='thread ' + tid + ' turn ' + turn_id))
    return {'result': 'started', 'wp': wp, 'client': run['client'], 'thread_id': tid, 'turn_id': turn_id, 'request_id': request}


def launch_review(ws, args):
    if not local_roles(ws) or ws.config.get('continuation') != 'auto':
        raise AutonomyError('independent CLI review requires continuation: auto and owner-approved worker CLIs')
    if not is_claude(ws):
        codex_adapter.require_live_policy(ws, args.coordinator)
    wp = args.wp
    row, module, _ = runtime.api().wp_context(ws, wp)
    if row['status'] != 'REVIEW' or not args.head or not re.fullmatch(r'[0-9a-f]{40}', args.head):
        raise AutonomyError('review requires REVIEW and the full --head SHA from review-start')
    entry = review_policy.entry_of(ws, wp)
    now = review_policy.current_round(entry)
    if entry['rounds'] and (not now or not args.head.startswith(now['sha'])):  # Before 0.23.0 reports kept 10 characters.
        raise AutonomyError(f'no open review round of {wp} at this head: run orch.py review-start {wp} first')
    url = pr_url(row)
    if url and pr_observation(url).get('headRefOid') != args.head:
        raise AutonomyError('review head differs from current PR head')
    if args.since and not re.fullmatch(r'[0-9a-f]{40}', args.since):
        raise AutonomyError('revision review requires a full --since SHA')
    run = selection(ws, 'review', {}, args.cli, args.model, args.effort, args.reason)
    request = str(uuid.uuid4())
    prior = registry(ws)[1]['reviews'].get(wp)
    live = session_policy.live_sessions(ws, registry(ws)[1], ws.wp_rows(), time.time())
    if live['free'] <= 0:
        raise AutonomyError(f'review queued: {live["total"]} live sessions reach session_policy.max_live {live["limit"]}')
    if getattr(args, 'retry', False):
        existing = (local_result(ws, prior) if prior and prior['state'] == 'started'
                    and prior['head'] == args.head else None)
        if not existing or existing['status'] not in ('failed', 'interrupted'):
            raise AutonomyError('review retry requires a failed or interrupted run at the same head')
    elif prior:
        # A reviewer of an earlier round is done with when its round is finished and this is another head.
        rounds = [r for r in entry['rounds'] if r['sha'] and str(prior.get('head')).startswith(r['sha'])]
        done = prior.get('head') != args.head and rounds and rounds[-1]['state'] == 'finished' and \
            prior.get('state') == 'started' and local_result(ws, prior)
        if not done:
            raise AutonomyError('review already reserved; inspect the recorded review')
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        _, data = registry(fresh); owner(data, args.coordinator, args.generation); require_enabled(fresh, data)
        if data['reviews'].get(wp) != prior or fresh.wp_rows()[wp] != row:
            raise AutonomyError('review reservation or WP changed; inspect current state')
        if prior:
            data.setdefault('retired_reviews', []).append(prior)
        data['reviews'][wp] = {**run, 'request_id': request, 'state': 'preparing', 'wp': wp,
                               'head': args.head, 'generation': args.generation, 'coordinator': args.coordinator}
        persist(fresh, data)
        fresh.journal(f"{wp}: review via {run['client']} {run['model']} {run['effort']} ({run['reason']})",
                      wp=wp, evidence=request)
    directory = state_io.runtime_dir() / 'review-clones' / request
    directory.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(['git', 'clone', '--no-local', '--no-checkout', str(module.repo.local), str(directory)], check=True)
    base = streams.git(module.repo.local, 'rev-parse', streams.base_ref(module.repo)).stdout.strip()
    if not re.fullmatch(r'[0-9a-f]{40}', base):
        raise AutonomyError('review base cannot be resolved')
    for revision in (args.head, base, args.since):
        if revision and streams.git(directory, 'cat-file', '-e', revision + '^{commit}').returncode:
            subprocess.run(['git', '-C', str(directory), 'fetch', '--no-tags', 'origin', revision], check=True)
    subprocess.run(['git', '-C', str(directory), 'checkout', '--detach', args.head], check=True)
    # The coordinator records and checks the verdict. No reviewer writes program state.
    scope = f'Review the revision diff from {args.since} and all previous findings.' if args.since else f'Review against base {base}.'
    prompt = (f'Assignment {request}. Independent review of {wp} at exact head {args.head}. {scope} '
              f'Read {ws.wp_path(row["wp"])}, prior findings for {wp} under {ws.root / "reports"}, and both project instruction files. '
              'This is a disposable clone. Return actionable findings and ACCEPTED or REVISE advice with evidence. '
              + ('Start your final message with ACCEPTED or REVISE on its own first line (advice; the program decides '
                 'by the ratings). ' if is_claude(ws) else '') +
              'Report checks you could not run. Do not edit module code or program state. Do not push, merge or deploy.\n\n'
              + review_policy.reviewer_context(ws, wp) + '\n\n'
              + (Path(__file__).resolve().parent.parent / 'references/severity.md').read_text(encoding='utf-8'))
    return spawn_run(ws, wp, module, run, request, directory, prompt, args.coordinator, args.generation)


def configure_claude_workers(ws, args):
    """0.20.0: the owner approves which worker CLIs a Claude Code coordinator may start itself
    (codex exec, claude -p) and with which access; written to the claude: block of orch.yaml."""
    if not args.evidence:
        raise AutonomyError('configure-local requires evidence of the owner-confirmed setup')
    if args.continuation not in ('auto', 'manual'):
        raise AutonomyError('ask the owner for --continuation auto or manual')
    allowed = args.agent_cli or []
    if not allowed or len(set(allowed)) != len(allowed) or any(
            cli not in allowed for cli in (args.implement_cli, args.review_cli)):
        raise AutonomyError('ask for allowed --agent-cli (each once) and initial --implement-cli and --review-cli')
    if args.yolo and (args.sandbox_mode or args.claude_permission_mode):
        raise AutonomyError('--yolo is a complete access profile; omit other permission flags')
    if not args.yolo and 'codex' in allowed and args.sandbox_mode not in exec_worker.SANDBOXES:
        raise AutonomyError('ask for --sandbox-mode of codex exec workers (workspace-write recommended)')
    settings = {'agent_cli': allowed, 'implement_cli': args.implement_cli, 'review_cli': args.review_cli,
                'yolo': bool(args.yolo)}
    if args.sandbox_mode:
        settings['sandbox_mode'] = args.sandbox_mode
    if args.claude_permission_mode:
        settings['claude_permission_mode'] = args.claude_permission_mode
    path = ws.root / 'orch.yaml'
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        fresh.require_open('configure-local')
        _, data = registry(fresh)
        if data['autonomy']['enabled']:
            raise AutonomyError('pause existing autonomy before changing the owner-approved worker configuration')
        old = path.read_text(encoding='utf-8')
        block = 'claude:\n' + ''.join(f'  {key}: {json.dumps(value)}\n' for key, value in settings.items())
        match = re.search(r'(?m)^claude:[^\n]*\n(?:^[ \t]+[^\n]*\n)*', old)
        updated = old[:match.start()] + block + old[match.end():] if match else old.rstrip() + '\n' + block
        setting = 'continuation: ' + args.continuation + '\n'
        updated, changed = re.subn(r'(?m)^continuation:[^\n]*\n', lambda m: setting, updated)
        if not changed:
            updated = updated.rstrip() + '\n' + setting
        if updated != old:
            runtime.save(path, updated)
        runtime.api().Workspace(ws.root).journal('owner approved worker CLIs for the Claude Code coordinator: '
                                                 + ', '.join(allowed), evidence=args.evidence)
    return {'result': 'configured', 'claude': settings, 'continuation': args.continuation}


def configure_local(ws, args):
    if is_claude(ws):
        return configure_claude_workers(ws, args)
    if codex_transport.private_mode():
        raise AutonomyError('this configuration applies to ordinary local Codex programs')
    if not args.evidence:
        raise AutonomyError('configure-local requires evidence of the owner-confirmed setup')
    args.sessions = 'local'
    codex_adapter.validate_init(args)
    proposal = runtime.api().parse_yaml(codex_adapter.init_config(args))
    path = ws.root / 'orch.yaml'
    with state_io.transaction(ws.root):
        fresh = runtime.api().Workspace(ws.root)
        fresh.require_open('configure-local')
        _, data = registry(fresh)
        if data['autonomy']['enabled']:
            raise AutonomyError('pause existing autonomy before changing the owner-approved worker/access configuration')
        old = path.read_text(encoding='utf-8')
        # Preserve unknown settings and nested model/MCP configuration verbatim.
        match = re.search(r'(?m)^codex:[^\n]*\n(?:^[ \t]+[^\n]*\n)*', old)
        block = match.group(0) if match else 'codex:\n'
        settings = proposal['codex']
        for key in (*settings, 'claude_permission_mode') if 'claude_permission_mode' not in settings else settings:
            line = f'  {key}: {json.dumps(settings[key], ensure_ascii=False)}\n' if key in settings else ''
            pattern = rf'(?m)^  {key}:[^\n]*\n'
            block, replaced = re.subn(pattern, lambda match: line, block)
            if not replaced:
                block += line
        updated = old[:match.start()] + block + old[match.end():] if match else old.rstrip() + '\n' + block
        setting = 'continuation: ' + args.continuation + '\n'
        updated, changed = re.subn(r'(?m)^continuation:[^\n]*\n', lambda match: setting, updated)
        if not changed:
            updated = updated.rstrip() + '\n' + setting
        if updated != old:
            runtime.save(path, updated)
        refreshed = runtime.api().Workspace(ws.root)
        refreshed.journal('owner confirmed local CLI and permission settings', evidence=args.evidence)
        settings = codex_adapter.write_settings(refreshed, 'all')
    return {'result': 'configured', 'settings': settings, 'running': False}


def cmd_autonomy(args):
    ws = runtime.workspace(args)
    action = args.action
    if action != 'subagent-start':
        args.role = getattr(args, 'role', None) or 'implement'
        if args.role not in ('implement', 'review'):
            raise AutonomyError(f'--role must be implement or review for {action}, not {args.role}')
    if action == 'configure-local':
        print(json.dumps(configure_local(ws, args), ensure_ascii=False, indent=2))
        return 0
    if action == 'configure':
        if not args.continuation or not args.evidence:
            raise AutonomyError('configure requires --continuation auto|manual and --evidence of the owner choice')
        import safe_edit
        path = ws.root / 'orch.yaml'
        old = path.read_text(encoding='utf-8')
        value = 'continuation: ' + args.continuation
        new = re.sub(r'(?m)^continuation:.*$', value, old) if re.search(r'(?m)^continuation:', old) else old + '\n' + value + '\n'
        with state_io.transaction(ws.root):
            safe_edit.replace_once(path, old, new)
            if args.continuation == 'manual':
                _, data = registry(ws)
                data['autonomy']['enabled'] = False
                reset_self_check(ws)
                persist(ws, data)
            ws.journal('continuation: ' + args.continuation, evidence=args.evidence)
        print(json.dumps({'continuation': args.continuation, 'running': False,
                          'next': 'claim this coordinator, then enable and inspect next --json' if args.continuation == 'auto' else 'wait for the owner launch command'}))
        return 0
    if action == 'reconcile-tmux':
        if not is_claude(ws) or not args.evidence or not re.fullmatch(r'@\d+', args.window or ''):
            raise AutonomyError('reconcile-tmux needs Claude, --wp, --window @ID, and owner-checked --evidence')
        with state_io.transaction(ws.root):
            _, data = registry(ws)
            owner(data, args.coordinator, args.generation)
            record = data.get('tmux_windows', {}).get(args.wp)
            if not record or record.get('window'):
                raise AutonomyError('no unresolved tmux reservation for this package')
            confirmed = {**record, 'window': args.window}
            if claude_adapter.tmux_window(confirmed)['state'] != 'open':
                raise AutonomyError('the window is unobservable on the originally reserved tmux server/session')
            data['tmux_windows'][args.wp] = confirmed
            persist(ws, data)
            ws.journal(f'{args.wp}: reconciled tmux window {args.window}', wp=args.wp, evidence=args.evidence)
        print(f'{args.wp}: tmux window {args.window} recorded')
        return 0
    if action == 'reconcile-launch':
        print(json.dumps(reconcile_launch(ws, args.wp, args.coordinator, args.generation, args.evidence, args.role), ensure_ascii=False, indent=2))
        return 0
    if action == 'launch':
        revision = Path(args.revision_file).read_text(encoding='utf-8').strip() if args.revision_file else None
        print(json.dumps(launch_local(ws, args.wp, args.coordinator, args.generation,
                                     args.cli, args.model, args.effort, args.reason, revision,
                                     getattr(args, 'session', None)), ensure_ascii=False, indent=2))
        return 0
    if action in ('register-run', 'stop', 'ack', 'subagent-start', 'subagent-end'):
        if action.startswith('subagent-'):
            args.subagent_action = action.split('-', 1)[1]
            result = subagent(ws, args)
        else:
            result = {'register-run': register_run, 'stop': stop_run, 'ack': ack_result}[action](ws, args)
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    if action == 'review':
        print(json.dumps(launch_review(ws, args), ensure_ascii=False, indent=2))
        return 0
    if action == 'result':
        _, data = registry(ws)
        run = data['reviews' if args.role == 'review' else 'launches'].get(args.wp)
        if not run or run['state'] != 'started':
            raise AutonomyError('no confirmed run; reconcile the original reservation')
        print(json.dumps({'assignment': run, 'result': local_result(ws, {'client': 'codex', **run})},
                         ensure_ascii=False, indent=2))
        return 0
    if action == 'self-check':
        print(json.dumps(record_self_check(ws, args), ensure_ascii=False))
        return 0
    if action == 'watch':
        if not args.token:
            raise AutonomyError('watch is managed by autonomy enable/resume')
        return run_watcher(ws, args.token, stdout=getattr(args, 'stdout', False))
    if action in ('enable', 'resume'):
        if not is_claude(ws):
            codex_adapter.require_live_policy(ws, args.coordinator)
        if ws.config.get('continuation') == 'manual':
            raise AutonomyError('manual continuation selected; configure auto with the owner choice before enabling')
        if is_claude(ws):
            claude_adapter.capabilities()
            if observe_thread(ws, args.coordinator)['status']['type'] == 'notLoaded':
                raise AutonomyError('coordinator session is not live on this host')
        else:
            caps = runtime.check_capabilities(ws)
            if not caps.get('queue'):
                raise AutonomyError('codex queue is unavailable; autonomy cannot be enabled')
            observe_thread(ws, args.coordinator)  # Prove access to the owning shared server before writes.
    if action == 'status':
        _, data = registry(ws)
        state = read_watch(ws)
        result = {'settings': data['autonomy'], 'coordinator': data.get('coordinator'), 'watcher': state,
                  'continuation': ws.config.get('continuation', 'undecided'),
                  'running': bool(data['autonomy']['enabled'] and not state.get('error') and not state.get('stopped') and
                                  (watcher_alive(state) or state.get('mode') == 'private-owner'))}
        if result['running'] and not is_claude(ws):
            try:
                live = observe_thread(ws, data['coordinator']['thread_id'])
                if live.get('status', {}).get('type') == 'notLoaded':
                    result.update(running=False, observation_error='coordinator is not loaded')
            except (OSError, ValueError, subprocess.TimeoutExpired, codex_transport.TransportError) as error:
                result.update(running=False, observation_error=str(error))
        if not result['running'] and not is_claude(ws):
            result['recovery_command'] = codex_adapter.shell_join([
                'codex', '--cd', str(ws.git_top), *codex_adapter.descriptor(ws, 'orchestrator')['argv'],
                f'Resume the program at {ws.root}. Reconcile existing assignments, recover this coordinator and continue the authorized work.'])
    elif action in ('claim', 'recover'):
        if ws.config.get('client', 'claude') not in ('codex', 'claude') or (ws.config.get('sessions') or 'local') != 'local':
            raise AutonomyError('autonomy is available to local Codex or Claude Code programs only')
        live = observe_thread(ws, args.coordinator)
        private_binding = codex_transport.private_coordinator(args.coordinator, live.get('cwd'), args.pid)
        if codex_transport.private_mode() and not private_binding:
            raise AutonomyError('coordinator does not match protected private-owner registration')
        allowed = {ws.root.resolve(), Path(ws.git_top).resolve()}
        allowed.update(m.repo.local.resolve() for m in ws.streams()[1].values())
        if not private_binding and (not live.get('cwd') or Path(live['cwd']).resolve() not in allowed):
            raise AutonomyError('coordinator cwd must be the program checkout or a configured module repository')
        if live.get('status', {}).get('type') == 'notLoaded':
            raise AutonomyError('coordinator must be loaded in the owning Codex runtime')
        if live.get('pid') and live['pid'] != args.pid:
            raise AutonomyError('PID does not belong to the live coordinator session')
        proof = process_identity(args.pid)
        if not args.evidence:
            raise AutonomyError('claim requires confirmation of coordinator process/session binding')
        with state_io.transaction(ws.root):
            _, data = registry(ws); previous = data.get('coordinator') or {}
            if previous and not previous.get('released'):
                if action != 'recover' or not args.previous_stopped:
                    raise AutonomyError('active owner exists; lease expiry does not permit takeover')
                # Explicit owner-confirmed recovery; old reservations/outbox stay
                # intact and block replacement assignments until reconciliation.
                data.setdefault('ownership_history', []).append({**previous, 'recovery_evidence': args.previous_stopped})
            data['generation'] += 1
            result = {'thread_id': args.coordinator, 'generation': data['generation'], 'process': proof,
                      'identity': thread_identity(live), 'evidence': args.evidence, 'released': False,
                      'claimed_at': time.time(), 'lease_until': time.time() + 1800}
            data['coordinator'] = result; persist(ws, data)
    elif action == 'consume':
        result = consume(ws, args.signal, args.coordinator, args.generation, args.evidence)
    else:
        with state_io.transaction(ws.root):
            _, data = registry(ws)
            if action != 'pause':
                owner(data, args.coordinator, args.generation)
            if action == 'release':
                data['coordinator']['released'] = True
            elif action == 'pause':
                data['autonomy']['enabled'] = False
                reset_self_check(ws)
            elif action in ('enable', 'resume'):
                ws.require_open('enable autonomy')
                if ws.config.get('client', 'claude') not in ('codex', 'claude') or (ws.config.get('sessions') or 'local') != 'local':
                    raise AutonomyError('autonomy requires a local Codex or Claude Code program')
                settings = data['autonomy']
                for name in ('max_parallel_sessions', 'interval_seconds', 'session_reuse', 'stall_minutes', 'min_wake_seconds'):
                    value = getattr(args, name, None)
                    if value is not None:
                        settings[name] = value
                if settings['max_parallel_sessions'] < 1 or settings['interval_seconds'] < 10 or settings['stall_minutes'] < 5:
                    raise AutonomyError('positive parallel limit, interval >= 10 seconds and stall >= 5 minutes are required')
                if settings.get('min_wake_seconds', 0) < 0:
                    raise AutonomyError('min_wake_seconds must be 0 (off) or more')
                if not settings['enabled']:
                    reset_self_check(ws)
                settings['enabled'] = True
            result = data['autonomy']; persist(ws, data)
        if action in ('enable', 'resume'):
            result = {**result, **start_watcher(ws)}
            state = read_watch(ws)
            result['running'] = bool(not state.get('error') and not state.get('stopped') and
                                     (watcher_alive(state) or state.get('mode') == 'private-owner'))
            result['next'] = 'Inspect autonomy status and next --json. Continue only after observation succeeds.'
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


def cmd_session(args):
    if args.action == 'compacted':
        # PostCompact hook of a module session: never fails the hook, writes a runtime receipt only.
        try:
            payload = json.loads(sys.stdin.read() or '{}')
            claude_adapter.record_compaction(Path(getattr(args, 'workspace', None) or '.').resolve(), payload)
        except (OSError, ValueError, claude_adapter.ClaudeError):
            pass
        return 0
    ws = runtime.workspace(args)
    if args.action not in ('discover', 'attach', 'compact', 'reconcile-send'):
        if not args.assignment or args.assignment not in registry(ws)[1]['assignments']:
            raise AutonomyError('session action requires a known --assignment ID')
    if args.action == 'discover' and is_claude(ws):
        _, data = registry(ws)
        repos = {m.repo.key: m.repo for m in ws.streams()[1].values()}
        rows = claude_adapter.agents()
        found = []
        for repo in repos.values():
            for worktree in streams.worktrees(repo):
                path = Path(worktree['path']).resolve()
                for row in rows:
                    if row.get('cwd') and Path(row['cwd']).resolve() == path:
                        live = claude_adapter.normalize(row)
                        found.append({'thread_id': live['id'], 'name': live['name'], 'pid': live['pid'],
                                      'worktree': str(path), 'status': live['status'], 'repo': repo.id,
                                      'registered': 'claude:' + live['id'] in data['instances'],
                                      'confirmation_required': True})
        result = {'sessions': found}
    elif args.action == 'discover':
        found = []
        _, data = registry(ws)
        repos = {m.repo.key: m.repo for m in ws.streams()[1].values()}
        with codex_transport.server(shared=True, remote=endpoint(ws)) as api:
            for repo in repos.values():
                for worktree in streams.worktrees(repo):
                    cursor = None
                    while True:
                        params = {'cwd': str(Path(worktree['path']).resolve()), 'limit': 100,
                                  'sourceKinds': ['cli', 'vscode', 'appServer']}
                        if cursor:
                            params['cursor'] = cursor
                        page = api.call('thread/list', params)
                        for thread in page['data']:
                            found.append({'thread_id': thread['id'], 'worktree': thread['cwd'],
                                          'status': thread.get('status'), 'repo': repo.id,
                                          'registered': 'codex:' + thread['id'] in data['instances'],
                                          'confirmation_required': True})
                        cursor = page.get('nextCursor')
                        if not cursor:
                            break
        result = {'sessions': found}
    elif args.action == 'reconcile-send':
        _, before = registry(ws); owner(before, args.coordinator, args.generation)
        entry = before['outbox'].get(args.request_id)
        if not entry or entry.get('assignment_id'):
            raise AutonomyError('reconcile-send requires a legacy --request-id')
        live = observe_thread(ws, entry['thread_id'], history=True)
        consumed = any(turn.get('status') == 'completed' and any(
            item.get('type') == 'userMessage' and ''.join(p.get('text', '') for p in item.get('content', []) if p.get('type') == 'text') == entry['message']
            for item in turn.get('items', [])) for turn in live.get('turns', []))
        if consumed:
            with state_io.transaction(ws.root):
                _, data = registry(ws); owner(data, args.coordinator, args.generation)
                if data['revision'] != before['revision']:
                    raise AutonomyError('legacy outbox changed during observation; retry reconcile-send')
                data['outbox'][args.request_id].update(sending=False, outcome_unknown=False, delivered=True, consumed=True)
                persist(ws, data)
        result = {'result': 'consumed' if consumed else 'outcome_unknown', 'request_id': args.request_id}
    elif args.action == 'attach':
        result = attach(ws, args)
    elif args.action == 'transition':
        result = transition(ws, args.assignment, args.thread)
    elif args.action in ('started', 'reconcile'):
        result = reconcile(ws, args.assignment, args.coordinator, args.generation, args.evidence)
    elif args.action == 'assign':
        result = reserve(ws, args.wp, args.coordinator, args.generation)
    elif args.action == 'send':
        result = send_assignment(ws, args.assignment, args.coordinator, args.generation)
    elif args.action == 'sent':
        if args.outcome not in ('queued', 'outcome_unknown', 'not_sent') or not args.evidence:
            raise AutonomyError('sent requires queued|outcome_unknown|not_sent and transport evidence; never infer non-delivery')
        if args.outcome == 'not_sent' and not is_claude(ws):
            raise AutonomyError('not_sent records an explicit Claude SendMessage refusal only')
        with state_io.transaction(ws.root):
            _, data = registry(ws); owner(data, args.coordinator, args.generation)
            a = data['assignments'][args.assignment]
            if args.outcome == 'not_sent':
                # Proven non-delivery (tool returned "Not sent" or the recipient declined it):
                # the reservation stays, the send intent is cleared for a later checked retry.
                if a['state'] != 'sending':
                    raise AutonomyError('not_sent applies to the pending send only; reconcile instead')
                a['state'] = 'reserved'
                data['outbox'][args.assignment].update(evidence=args.evidence, sending=False, not_sent=True)
            else:
                if a['state'] not in ('started', 'completed'):
                    a['state'] = args.outcome
                data['outbox'][args.assignment].update(evidence=args.evidence, sending=args.outcome == 'outcome_unknown')
            persist(ws, data); result = a
    elif args.action == 'cancel':
        _, before = registry(ws)
        assignment = before['assignments'].get(args.assignment)
        if not assignment or assignment['state'] not in ('reserved', 'sending', 'queued', 'outcome_unknown'):
            raise AutonomyError('cancel is only for a not-yet-started assignment')
        if not args.evidence:
            raise AutonomyError('cancel requires concrete evidence that the recipient writer was stopped')
        instance = before['instances'][assignment['session']]
        proof = instance.get('confirmation') or {}
        observation = process_observation(proof.get('process'))
        if observation['state'] == 'unavailable':
            raise AutonomyError('recipient process observation unavailable; retain reservation: ' + observation['reason'])
        if observation['state'] == 'live':
            raise AutonomyError('confirmed recipient process still exists; stop/reconcile it before cancellation')
        live = observe_thread(ws, instance['thread_id'])
        if live.get('status', {}).get('type') not in ('idle', 'notLoaded'):
            raise AutonomyError('recipient is active or its state is unknown; retain reservation')
        with state_io.transaction(ws.root):
            _, data = registry(ws); owner(data, args.coordinator, args.generation)
            if data['revision'] != before['revision']:
                raise AutonomyError('assignment changed during cancellation; reconcile again')
            if runtime.api().Workspace(ws.root).wp_rows()[assignment['wp']]['status'] != 'DISPATCHING':
                raise AutonomyError('WP has advanced; do not cancel its reservation')
            for lock in runtime.api().locks(ws):
                if lock['holder'] == assignment['wp']:
                    runtime.api().release(ws, lock['lock'], assignment['wp'])
            data['assignments'][args.assignment].update(state='cancelled', stop_evidence=args.evidence)
            data['instances'][assignment['session']].update(state='stopped', assignment_id=None)
            for record in data['sessions'].values():
                if record['thread_id'] == instance['thread_id']:
                    record['state'] = 'stopped'
            runtime.api().cmd_set(argparse.Namespace(workspace=str(ws.root), wp=assignment['wp'], column='status',
                                                     text='READY', quiet=True, evidence=args.evidence))
            persist(ws, data); result = {'result': 'cancelled', 'assignment_id': args.assignment}
    elif args.action == 'recover-transition':
        _, data = registry(ws); owner(data, args.coordinator, args.generation)
        assignment = data['assignments'][args.assignment]
        instance = data['instances'][assignment['session']]
        if not args.evidence or observe_thread(ws, instance['thread_id']).get('status', {}).get('type') != 'idle':
            raise AutonomyError('transition recovery requires an idle recipient and evidence that setup effects were inspected')
        receipt = transition_path(ws, args.assignment)
        with state_io.transaction(ws.root):
            _, current = registry(ws); owner(current, args.coordinator, args.generation)
            if current['revision'] != data['revision']:
                raise AutonomyError('assignment changed during transition recovery')
            with state_io.transaction(receipt.parent):
                saved = json.loads(receipt.read_text(encoding='utf-8'))
                if saved.get('complete') or git_snapshot(Path(instance['worktree']))['branch'] != assignment['branch']:
                    raise AutonomyError('transition is complete or the branch changed; reconcile instead')
                saved.update(setup_started=False, recovery_evidence=args.evidence)
                state_io.atomic(receipt, json.dumps(saved).encode())
        result = {'result': 'transition_retry_authorized', 'assignment_id': args.assignment}
    elif args.action == 'compact' and is_claude(ws):
        result = compact_claude(ws, args)
    elif args.action == 'compact':
        _, data = registry(ws); owner(data, args.coordinator, args.generation)
        key = 'codex:' + str(args.thread)
        instance = data['instances'].get(key)
        if not instance:
            raise AutonomyError('compact requires a registered thread')
        if instance.get('assignment_id') and data['assignments'][instance['assignment_id']]['state'] not in ('completed', 'cancelled', 'started'):
            raise AutonomyError('reconcile pending assignment before compaction')
        live = observe_thread(ws, args.thread)
        if live.get('status', {}).get('type') != 'idle':
            raise AutonomyError('compaction requires an idle session')
        with state_io.transaction(ws.root):
            _, data = registry(ws); owner(data, args.coordinator, args.generation)
            data['instances'][key]['context_state'] = 'compacting'; persist(ws, data)
        result = codex_transport.compact(args.thread, remote=endpoint(ws))
        with state_io.transaction(ws.root):
            _, data = registry(ws)
            data['instances'][key]['context_state'] = 'ready' if result.get('completed') else 'outcome_unknown'
            persist(ws, data)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result.get('result') != 'outcome_unknown' else 2


def compact_claude(ws, args):
    """Claude never executes slash commands from messages. The owner types /compact in
    the module window; the module's PostCompact hook leaves a receipt that this call checks."""
    _, data = registry(ws); owner(data, args.coordinator, args.generation)
    key = 'claude:' + str(args.thread)
    instance = data['instances'].get(key)
    if not instance:
        raise AutonomyError('compact requires a registered session')
    if instance.get('assignment_id') and data['assignments'][instance['assignment_id']]['state'] not in ('completed', 'cancelled', 'started'):
        raise AutonomyError('reconcile pending assignment before compaction')
    receipt = claude_adapter.read_compaction(ws.root, args.thread) or {}
    requested = instance.get('compact_requested_at')
    if instance.get('context_state') == 'compacting' and requested:
        done = receipt.get('at', 0) > requested and receipt.get('cwd') and \
            Path(receipt['cwd']).resolve() == Path(instance['worktree']).resolve()
        live = observe_thread(ws, args.thread)
        if done and live['status']['type'] == 'idle':
            with state_io.transaction(ws.root):
                _, data = registry(ws); owner(data, args.coordinator, args.generation)
                data['instances'][key].update(context_state='ready', compacted=receipt)
                persist(ws, data)
            return {'result': 'compacted', 'session': key, 'receipt': receipt}
        return {'result': 'outcome_unknown', 'session': key,
                'reason': 'no PostCompact receipt after the request, or the session is not idle; reuse stays blocked'}
    if observe_thread(ws, args.thread)['status']['type'] != 'idle':
        raise AutonomyError('compaction requires an idle session')
    with state_io.transaction(ws.root):
        _, data = registry(ws); owner(data, args.coordinator, args.generation)
        data['instances'][key].update(context_state='compacting', compact_requested_at=time.time())
        persist(ws, data)
    return {'result': 'owner_action', 'session': key,
            'instruction': f'Owner: type in the window of session {instance.get("name")!r}: /compact keep the contracts '
                           'of the stream, open locks and the handover of the previous package. Then run this compact '
                           'command again to verify the PostCompact receipt.'}


def add_parsers(sub, common):
    research.add_parser(sub, common)
    p = sub.add_parser('next', parents=[common], help='read-only deterministic lifecycle actions and compatible dispatch wave')
    p.add_argument('--json', action='store_true'); p.set_defaults(func=cmd_next)
    p = sub.add_parser('autonomy', parents=[common], help='opt-in Codex/Claude coordinator ownership and local observation')
    p.add_argument('action', choices=('status', 'configure', 'configure-local', 'launch', 'review', 'result', 'self-check', 'reconcile-launch', 'reconcile-tmux', 'claim', 'recover', 'release', 'enable', 'pause', 'resume', 'watch', 'consume',
                                      'register-run', 'stop', 'ack', 'subagent-start', 'subagent-end'))
    p.add_argument('--coordinator'); p.add_argument('--generation', type=int); p.add_argument('--pid', type=int)
    p.add_argument('--continuation', choices=('auto', 'manual')); p.add_argument('--wp')
    p.add_argument('--evidence'); p.add_argument('--previous-stopped')
    p.add_argument('--session-reuse', choices=('auto', 'ask', 'never'))
    p.add_argument('--max-parallel-sessions', type=int); p.add_argument('--interval-seconds', type=int)
    p.add_argument('--stall-minutes', type=int, help='no executor activity for this long raises a stalled action (default 45)')
    p.add_argument('--signal'); p.add_argument('--token'); p.add_argument('--window')
    p.add_argument('--cli', choices=('codex', 'claude')); p.add_argument('--model'); p.add_argument('--effort')
    p.add_argument('--reason')
    p.add_argument('--role', help='implement or review (default implement); subagent-start: '
                   + ', '.join(session_policy.ROLE_DEFAULTS))
    p.add_argument('--head'); p.add_argument('--since'); p.add_argument('--revision-file'); p.add_argument('--report-file')
    p.add_argument('--retry', action='store_true', help='repeat a failed independent review at the same head')
    p.add_argument('--yolo', action='store_true')
    p.add_argument('--approval-policy', choices=('on-request', 'never', 'untrusted', 'on-failure'))
    p.add_argument('--sandbox-mode', choices=('read-only', 'workspace-write', 'danger-full-access'))
    p.add_argument('--agent-cli', choices=('codex', 'claude'), action='append')
    p.add_argument('--implement-cli', choices=('codex', 'claude'))
    p.add_argument('--review-cli', choices=('codex', 'claude'))
    p.add_argument('--claude-permission-mode', choices=('auto', 'acceptEdits', 'default', 'dontAsk'))
    p.add_argument('--stdout', action='store_true', help='Claude: print signals for the coordinator Monitor')
    p.add_argument('--min-wake-seconds', type=int,
                   help='hard minimum between two coordinator wakeups; new actions cannot bypass it (default 0: off)')
    p.add_argument('--round', type=int, help='register-run, stop: round number of the run')
    p.add_argument('--result-file', help='register-run: file the external process writes its final message to')
    p.add_argument('--session-id', help='register-run: CLI session/thread ID of the external process, when known')
    p.add_argument('--session', choices=('auto', 'resume', 'fresh'),
                   help='launch with --revision-file: continue the previous worker session or start a new one '
                        '(auto: session_policy.executor_resume)')
    p.add_argument('--grace', type=float, help='stop: seconds to wait after SIGTERM before SIGKILL (default 10)')
    p.add_argument('--id', help='subagent-end: ID returned by subagent-start')
    p.add_argument('--force', action='store_true', help='subagent-start beyond session_policy.max_live')
    p.set_defaults(func=cmd_autonomy)
    session_policy.add_parsers(sub, common)
