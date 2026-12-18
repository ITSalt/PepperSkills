"""Non-interactive executor and reviewer processes for a Claude Code coordinator (0.20.0).

`autonomy launch` and `autonomy review` of a Claude Code coordinator start `codex exec` or `claude -p`
through this wrapper: a detached process group in the package worktree (or the review clone). The final
message goes to a result file whose first line carries the verdict (READY, QUESTION, BLOCKED, ACCEPTED,
REVISE); the wrapper writes exit.json when the CLI ends. The coordinator records the wrapper's PID and
start identity, so the run is observed, stopped and resolved like a registered external run.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import claude_adapter  # noqa: E402
import claude_worker  # noqa: E402
import state_io  # noqa: E402
import streams  # noqa: E402

SANDBOXES = ('read-only', 'workspace-write', 'danger-full-access')


def cli_path(client):
    if client == 'claude':
        return claude_adapter.command()
    found = shutil.which('codex')
    if not found:
        raise streams.StreamError('Codex CLI is not on PATH')
    return [found]


def run_dir(request):
    return state_io.runtime_dir() / 'exec' / request


def command(ws, module, run, directory, path):
    """(argv, settings or None) of the CLI for this run; nothing is started here."""
    config = ws.config.get('claude') or {}
    if run['client'] == 'codex':
        yolo = config.get('yolo') is True
        sandbox = 'danger-full-access' if yolo else 'read-only' if run['role'] == 'review' else \
            config.get('sandbox_mode') or 'workspace-write'
        if sandbox not in SANDBOXES:
            raise streams.StreamError('claude.sandbox_mode must be read-only, workspace-write or danger-full-access')
        argv = [*cli_path('codex'), 'exec', '--cd', str(directory), '--sandbox', sandbox,
                '--output-last-message', str(path / 'result.md')]
        if run.get('model'):
            argv += ['--model', run['model']]
        if run.get('effort'):
            argv += ['-c', f'model_reasoning_effort="{run["effort"]}"']
        return argv + ['-'], None  # "-": the prompt comes from stdin
    mode, settings = claude_worker.launch_options(ws, module, run['role'], str(directory))
    session = ['--resume', run['resume_session']] if run.get('resume_session') else ['--session-id', run['thread_id']]
    argv = [*cli_path('claude'), '--print', '--output-format', 'text', '--permission-prompts', 'none', *session,
            '--model', run['model'], '--effort', run['effort'],
            '--strict-mcp-config', '--mcp-config', '{"mcpServers":{}}', '--settings', str(path / 'settings.json'), *mode]
    return argv, settings


def start(ws, module, run, prompt, directory):
    """Start the wrapper; (process, result file, exit file)."""
    path = run_dir(run['request_id'])
    path.mkdir(parents=True, mode=0o700, exist_ok=False)
    argv, settings = command(ws, module, run, directory, path)
    if settings is not None:
        state_io.atomic(path / 'settings.json', json.dumps(settings).encode(), mode=0o600)
    state_io.atomic(path / 'prompt.txt', prompt.encode(), mode=0o600)
    state_io.atomic(path / 'run.json', json.dumps({'client': run['client'], 'argv': argv,
                                                   'cwd': str(directory)}).encode(), mode=0o600)
    options = {'start_new_session': True} if os.name != 'nt' else {
        'creationflags': subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP}
    process = subprocess.Popen([sys.executable, str(Path(__file__).resolve()), str(path)], cwd=str(directory),
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                               **options)
    return process, path / 'result.md', path / 'exit.json'


def execute(path):
    spec = json.loads((path / 'run.json').read_text(encoding='utf-8'))
    returncode = None
    try:
        # claude -p prints its final text on stdout; codex exec writes it with --output-last-message.
        out = path / ('result.md' if spec['client'] == 'claude' else 'output.log')
        with (path / 'prompt.txt').open('rb') as stdin, out.open('wb') as stdout, \
                (path / 'error.log').open('wb') as stderr:
            returncode = subprocess.run(spec['argv'], cwd=spec['cwd'], stdin=stdin, stdout=stdout,
                                        stderr=stderr).returncode
    except OSError as error:
        (path / 'error.log').write_text(str(error), encoding='utf-8')
    finally:
        state_io.atomic(path / 'exit.json', json.dumps({'returncode': returncode}).encode(), mode=0o600)


if __name__ == '__main__':
    execute(Path(sys.argv[1]))
