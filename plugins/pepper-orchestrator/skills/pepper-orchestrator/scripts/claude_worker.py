"""Local Claude CLI worker with a durable result receipt."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid

import claude_adapter
import session_settings
import state_io
import streams


def directory(workspace, request):
    uuid.UUID(request)
    return state_io.runtime_dir() / 'claude-workers' / hashlib.sha256(str(workspace.resolve()).encode()).hexdigest() / request


def receipt(workspace, request):
    path = directory(workspace, request) / 'result.json'
    return json.loads(path.read_text(encoding='utf-8')) if path.exists() else None


def preflight(ws):
    if claude_adapter.version() < (2, 1, 285):
        raise streams.StreamError('Claude CLI workers require Claude Code 2.1.285 or later')
    config = (ws.config.get('claude') or {}) if ws.config.get('client', 'claude') == 'claude' else ws.config['codex']
    if os.name == 'nt' and not config.get('yolo'):
        raise streams.StreamError('Claude Bash sandbox requires macOS, Linux or WSL; run the sandboxed worker there')
    try:
        result = subprocess.run([*claude_adapter.command(), 'auth', 'status', '--json'],
                                capture_output=True, timeout=20, stdin=subprocess.DEVNULL)
        status = json.loads(result.stdout)
        if not status.get('loggedIn'):
            raise streams.StreamError('Claude CLI is not authorized; run claude auth login or configure its provider')
    except (OSError, ValueError, AttributeError, subprocess.TimeoutExpired) as error:
        raise streams.StreamError('cannot verify Claude CLI authorization') from error


def launch_options(ws, module, role, cwd):
    claude = ws.config.get('client', 'claude') == 'claude'
    # A Codex coordinator keeps its worker settings under codex:, a Claude Code coordinator under claude: (0.20.0).
    config = (ws.config.get('claude') or {}) if claude else ws.config['codex']
    yolo = config.get('yolo') is True
    settings, _ = session_settings.module_settings(ws.config, ws.root, module, ws.in_repo)
    settings['sandbox'] = {'enabled': not yolo, 'failIfUnavailable': not yolo,
                           'allowUnsandboxedCommands': False}
    permission = config.get('claude_permission_mode') or (ws.config.get('permission_mode') if claude else None)
    if not yolo and permission not in ('auto', 'acceptEdits', 'default', 'dontAsk'):
        raise streams.StreamError('record the owner-approved Claude permission mode before launching')
    mode = ['--dangerously-skip-permissions'] if yolo else [
        '--permission-mode', 'manual' if permission == 'default' else permission]
    if role == 'review' and not yolo:
        settings['sandbox']['filesystem'] = {'allowWrite': [str(cwd)]}
        mode += ['--disallowedTools', 'Edit,Write,NotebookEdit']
    return mode, settings


def start(ws, module, run, prompt):
    path = directory(ws.root, run['request_id'])
    path.mkdir(parents=True, mode=0o700, exist_ok=False)
    mode, settings = launch_options(ws, module, run['role'], run['worktree'])
    # A warm previous session of the same worker is continued (--resume); otherwise a new one.
    session = ['--resume', run['resume_session']] if run.get('resume_session') else ['--session-id', run['thread_id']]
    command = [*claude_adapter.command(), '--print', '--verbose', '--output-format', 'stream-json', '--permission-prompts', 'none',
               *session, '--model', run['model'], '--effort', run['effort'],
               '--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}', '--settings',
               str(path / 'settings.json'), *mode]
    state_io.atomic(path / 'settings.json', json.dumps(settings).encode(), mode=0o600)
    state_io.atomic(path / 'prompt.txt', prompt.encode(), mode=0o600)
    options = {'start_new_session': True} if os.name != 'nt' else {
        'creationflags': subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP}
    return subprocess.Popen([sys.executable, str(Path(__file__).resolve()), str(path), *command],
                            cwd=run['worktree'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, **options)


def execute(path, command):
    flag = '--resume' if '--resume' in command else '--session-id'
    session = command[command.index(flag) + 1]
    result = {'status': 'failed', 'text': 'Claude exited without a valid terminal result'}
    try:
        with (path / 'prompt.txt').open('rb') as prompt:
            process = subprocess.run(command, stdin=prompt, capture_output=True)
        diagnostic = process.stderr.decode('utf-8', errors='replace').lower()
        if 'bypass permissions' in diagnostic or 'bypasspermissions' in diagnostic:
            result['text'] = 'Claude CLI reported a bypass-permissions policy conflict'
        elif 'sandbox' in diagnostic and process.returncode:
            result['text'] = 'Claude CLI reported a sandbox policy or initialization error'
        result['returncode'] = process.returncode
        payload, initial = {}, {}
        for line in process.stdout.splitlines():
            event = json.loads(line)
            if event.get('session_id') != session:
                continue
            if event.get('type') == 'result':
                payload = event
            if event.get('type') == 'system' and event.get('subtype') == 'init':
                initial = event
        if payload:
            text = payload.get('result') or '\n'.join(payload.get('errors') or [])
            if text:
                result['text'] = text
            result['permission_mode'] = initial.get('permissionMode')
            result['model'] = initial.get('model')
            if process.returncode == 0 and not payload.get('is_error') and payload.get('subtype') == 'success':
                expected = ('bypassPermissions' if '--dangerously-skip-permissions' in command
                            else command[command.index('--permission-mode') + 1])
                actual = result['permission_mode']
                if actual == expected or (expected == 'manual' and actual == 'default'):
                    result['status'] = 'completed'
                else:
                    result['text'] = f'Claude CLI effective permission mode {actual!r} differs from {expected!r}'
            result['permission_denials'] = len(payload.get('permission_denials') or [])
            result['models'] = sorted(payload.get('modelUsage') or {})
    except (OSError, ValueError, AttributeError, TypeError) as error:
        result['text'] = f'Claude CLI result unavailable ({type(error).__name__}); inspect client authorization and policy'
    finally:
        state_io.atomic(path / 'result.json', json.dumps(result, ensure_ascii=False).encode(), mode=0o600)


if __name__ == '__main__':
    execute(Path(sys.argv[1]), sys.argv[2:])
