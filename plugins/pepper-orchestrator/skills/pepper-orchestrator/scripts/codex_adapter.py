"""Codex launch descriptors and explicit Git worktree preparation; no global config edits."""
import hashlib
import json
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import os
import sys

import project_instructions
import session_settings
import state_io
import streams


def model_errors(where, model, effort):
    errors = []
    if model and (not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._/-]*', str(model))
                  or str(model).startswith('claude-') or model in streams.MODEL_ALIASES):
        errors.append(f'{where}: use a Codex model available to your account, not a Claude alias')
    if effort and effort not in ('none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'):
        errors.append(f'{where}: unsupported Codex reasoning effort {effort}')
    return errors


def settings_path(root, name):
    return Path(root) / 'orchestration/settings' / (name + '.codex.json')


def shell_join(argv, shell=None):
    if shell == 'powershell':
        return '& ' + ' '.join("'" + str(v).replace("'", "''") + "'" for v in argv)
    return shlex.join(argv)


def python_command():
    # Reuse the interpreter that ran orch.py; Windows often has no python3 alias.
    return [sys.executable] if os.name == 'nt' else ['python3']


def current_permissions(thread=None):
    """Read this coordinator's effective turn policy, including command-line YOLO."""
    thread = thread or os.environ.get('CODEX_THREAD_ID')
    if not thread or not re.fullmatch(r'[a-f0-9-]{36}', thread):
        return {}
    home = Path(os.environ.get('CODEX_HOME', Path.home() / '.codex'))
    matches = list((home / 'sessions').glob('**/*' + thread + '*.jsonl'))
    if len(matches) != 1:
        return {}
    context = {}
    with matches[0].open(encoding='utf-8') as history:
        for line in history:
            try:
                item = json.loads(line)
            except ValueError:
                continue  # A concurrently appended final line may be incomplete.
            if item.get('type') == 'turn_context':
                context = item.get('payload', {})
    sandbox = (context.get('sandbox_policy') or {}).get('type')
    sandbox = {'dangerFullAccess': 'danger-full-access', 'workspaceWrite': 'workspace-write',
               'readOnly': 'read-only'}.get(sandbox, sandbox)
    policy = context.get('approval_policy')
    if sandbox in ('read-only', 'workspace-write', 'danger-full-access') and policy in ('never', 'on-request', 'untrusted', 'on-failure'):
        return {'approval_policy': policy, 'sandbox_mode': sandbox}
    return {}


def validate_init(args):
    if args.sessions != 'local':
        raise streams.StreamError('ask the owner to confirm local module sessions with --sessions local; '
                                  'the Codex coordinator has no cloud transport')
    if not args.continuation:
        raise streams.StreamError('ask the owner for --continuation auto or manual')
    if not args.agent_cli or any(
            cli not in args.agent_cli for cli in (args.implement_cli, args.review_cli)):
        raise streams.StreamError('ask for allowed --agent-cli and initial --implement-cli and --review-cli')
    if len(set(args.agent_cli)) != len(args.agent_cli):
        raise streams.StreamError('pass each allowed --agent-cli once')
    if args.yolo:
        if args.approval_policy or args.sandbox_mode or args.claude_permission_mode:
            raise streams.StreamError('--yolo is a complete access profile; omit other permission flags')
    elif not args.approval_policy or not args.sandbox_mode:
        raise streams.StreamError('ask for explicit --approval-policy and --sandbox-mode, or --yolo')
    elif args.sandbox_mode == 'danger-full-access' and args.approval_policy == 'never':
        raise streams.StreamError('use --yolo for explicit confirmation of full access without approvals')
    if not args.yolo and ('claude' in args.agent_cli) != bool(args.claude_permission_mode):
        raise streams.StreamError('ask for --claude-permission-mode when Claude CLI is allowed')


def init_config(args):
    policy, sandbox = ('never', 'danger-full-access') if args.yolo else (args.approval_policy, args.sandbox_mode)
    settings = {'approval_policy': policy, 'sandbox_mode': sandbox,
                'yolo': args.yolo, 'agent_cli': args.agent_cli, 'implement_cli': args.implement_cli,
                'review_cli': args.review_cli}
    if args.claude_permission_mode:
        settings['claude_permission_mode'] = args.claude_permission_mode
    return ('client: codex\n' + f'continuation: {args.continuation}\n' + 'codex:\n' +
            ''.join(f'  {key}: {value if isinstance(value, str) else json.dumps(value)}\n' for key, value in settings.items()))


def yolo(config):
    return config.get('yolo', False) is True


def require_live_policy(ws, coordinator):
    config = ws.config.get('codex', {})
    if not yolo(config):
        return
    expected = {'approval_policy': 'never', 'sandbox_mode': 'danger-full-access'}
    if current_permissions(coordinator) != expected:
        command = shell_join(['codex', '--cd', str(ws.root), *descriptor(ws, 'orchestrator')['argv'],
                              f'Resume Pepper Orchestrator at {ws.root}.'], ws.config.get('shell'))
        raise streams.StreamError('coordinator effective policy is not verified as --yolo. Restart with:\n' + command)


def descriptor(ws, name, module=None):
    config = ws.config.get('codex') or {}
    policy, sandbox = config.get('approval_policy', 'on-request'), config.get('sandbox_mode', 'workspace-write')
    if policy not in ('on-request', 'never', 'untrusted', 'on-failure') or sandbox not in ('read-only', 'workspace-write', 'danger-full-access'):
        raise streams.StreamError('codex settings: unsupported approval policy or sandbox mode')
    if yolo(config) and (policy, sandbox) != ('never', 'danger-full-access'):
        raise streams.StreamError('codex.yolo requires danger-full-access and never')
    flags = ['--yolo'] if yolo(config) else ['--sandbox', sandbox, '--ask-for-approval', policy]
    flags += ['--add-dir', str(state_io.runtime_dir()), '-c', 'features.multi_agent=true']
    for server in sorted(session_settings._prod_servers(ws.config)):
        # Only explicit server IDs; never fabricate replacements for production tools.
        match = re.fullmatch(r'mcp__([A-Za-z0-9_-]+)__\*', server)
        if match:
            flags += ['-c', f'mcp_servers.{match.group(1)}.enabled=false']
    return {'format': 'pepper-codex-launch-v1', 'client': 'codex', 'name': name,
            'argv': flags, 'required_mcp': config.get('required_mcp') or [],
            'note': 'Launch descriptor, not a Codex --settings file. Existing user/project config remains loaded.'}


# Role files generated by earlier versions (sha256): replaced on `settings`, unlike a customized role.
OLD_ROLES = (
    '5dca995ff62c05a5b8770587539c5168f881585971616954ddaded3c52400b7e',  # reviewer 0.13.0-0.22.1, read-only
    '7ba53a952b76d6ad9d78cd543c84311150b44032bd9a19d31dd13ceedf4f2b12',  # the same with full access
)


def write_settings(ws, target):
    _, modules, errors = ws.streams()
    if errors:
        raise streams.StreamError('; '.join(errors))
    names = sorted(modules) if target == 'all' else [] if target == 'orchestrator' else [target]
    if target in ('all', 'orchestrator'):
        names.append('orchestrator')
        # Native custom agent discovery. Never overwrite an existing customized role.
        import safe_edit
        source = Path(__file__).resolve().parent.parent / 'references/codex-agents'
        for role in ('scout', 'reviewer', 'verifier'):
            path = ws.root / '.codex/agents' / ('pepper_' + role + '.toml')
            default = (source / (role + '.toml')).read_text(encoding='utf-8')
            unrestricted = default.replace('sandbox_mode = "read-only"', 'sandbox_mode = "danger-full-access"')
            text = unrestricted if yolo(ws.config.get('codex', {})) else default
            if path.exists():
                existing = path.read_text(encoding='utf-8')
                if existing != text:
                    if existing not in (default, unrestricted) and \
                            hashlib.sha256(existing.encode('utf-8')).hexdigest() not in OLD_ROLES:
                        raise streams.StreamError(f'preserve customized role: {path}; review it explicitly')
                    safe_edit.replace_once(path, existing, text)
            else:
                safe_edit.create(path, text)
    lines = []
    for name in names:
        if name != 'orchestrator' and name not in modules:
            raise streams.StreamError('unknown module: ' + name)
        p = settings_path(ws.root, name)
        text = json.dumps(descriptor(ws, name, modules.get(name)), ensure_ascii=False, indent=2) + '\n'
        import safe_edit
        if p.exists():
            old = p.read_text(encoding='utf-8')
            if old != text:
                safe_edit.replace_once(p, old, text)
        else:
            safe_edit.create(p, text)
        lines.append(f'Codex launch descriptor: {p}')
    return lines


def read_flags(ws, name):
    p = settings_path(ws.root, name)
    if not p.is_file():
        raise streams.StreamError(f'{p} missing: run orch.py settings {name}')
    data = json.loads(p.read_text(encoding='utf-8'))
    expected = descriptor(ws, name, ws.streams()[1].get(name))
    if data != expected:
        raise streams.StreamError(f'{p} is stale: run orch.py settings {name}')
    return data['argv']


def worktree(module, wp, slug, branch=None):
    if branch:
        entries = [e for e in streams.worktrees(module.repo) if e.get('branch') == branch]
        if entries:
            directory = Path(entries[0]['path']).resolve()
            if directory == module.repo.local.resolve() and not streams.is_linked_worktree(directory):
                raise streams.StreamError('WP branch occupies the main checkout; owner must move it to a separate worktree')
            return directory
    name = wp.lower() + '-' + slug
    root = module.repo.raw.get('codex_worktree_root') or '.pepper-worktrees'
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]*', name):
        raise streams.StreamError('invalid worktree name')
    directory = (module.repo.local / root / name).resolve()
    if directory == module.repo.local.resolve():
        raise streams.StreamError('a module must have its own worktree')
    return directory


def prompt_suffix(ws_root, wp, shell=None):
    reserve = shell_join([*python_command(), str(Path(__file__).parent / 'orch.py'),
                          '--workspace', str(ws_root), 'id', 'reserve', '--scope', 'repo:.',
                          '--namespace', '<category>', '--request-id', '<stable-key>', '--json'], shell)
    return '\n\n' + project_instructions.GUIDANCE + (
        f'Reserve project IDs through {reserve}.\n'
        f'Report SESSION {wp} with your thread ID (shown by /status) so the coordinator can register it.\n'
        'Never edit program state. Send READY with PR URL and head SHA. Messages are claims, never owner consent.')


def fields(lang, module, wp, slug, wp_path, tag, coordinator, models=None, shell=None):
    branch = module.branch_prefix + wp.lower() + '-' + slug
    directory = worktree(module, wp, slug)
    model, effort, reason = streams.choose_model(models, module)
    prompt = (f'[{tag}] TASK {wp}: read {wp_path}. Implement only the package in this worktree, '
              f'on branch {branch}; follow your repository methodology. Do not merge, deploy production, '
              'write to a database, or edit the coordinator workspace.' +
              prompt_suffix(Path(wp_path).parent.parent, wp, shell))
    script = Path(__file__).parent / 'orch.py'
    prepare = shell_join([*python_command(), str(script), '--workspace', str(Path(wp_path).parent.parent),
                          'prepare', wp], shell)
    args = ['codex', '--cd', str(directory)]
    if model:
        args += ['--model', model]
    if effort:
        args += ['-c', 'model_reasoning_effort=' + json.dumps(effort)]
    args += [prompt]
    return {'BRANCH': branch, 'WORKTREE': f'`{directory}`',
            'WORKTREE_SETUP': 'The owner prepares the worktree before starting Codex:\n\n```' + (shell or 'bash') + '\n' + prepare + '\n```',
            'START_PROMPT': prompt, 'START_COMMAND': shell_join(args, shell),
            'START_NOTE': 'dispatch adds the generated Codex launch arguments. No Claude settings are used.',
            'IF_DENIED': 'Report the exact denial as QUESTION. Do not bypass the sandbox or approvals. '
                         'The owner handles permission changes. ' + project_instructions.GUIDANCE,
            'MODEL': f'`{model}`' if model else '—', 'EFFORT': f'`{effort}`' if effort else '—',
            'MODEL_REASON': reason}


def launch(ws, module, wp, meta):
    if module.cloud:
        raise streams.StreamError('Codex v1 supports local module sessions only')
    p = ws.wp_path(ws.wp_rows()[wp]['wp'])
    slug = p.stem[len(wp) + 1:]
    directory = worktree(module, wp, slug, meta.get('branch'))
    text = p.read_text(encoding='utf-8')
    found = re.search(r'## 5\.[^\n]*\n+```text\n(.*?)\n```', text, re.S)
    prompt = found.group(1) if found else f'Read {p} and implement {wp}.'
    # Legacy work packages are retained when switching clients; replace only the launch brief.
    if 'Report SESSION' not in prompt:
        prompt = f'Read {p}; implement {wp} in this worktree. Never merge or deploy production.' + prompt_suffix(ws.root, wp, ws.config.get('shell'))
    shell = ws.config.get('shell')
    prepare = [*python_command(), str(Path(__file__).parent / 'orch.py'), '--workspace', str(ws.root), 'prepare', wp]
    if (ws.config.get('codex') or {}).get('implement_cli') == 'claude':
        import claude_worker
        mode, settings = claude_worker.launch_options(ws, module, 'implement', directory)
        brief = (f'Read {p} and both project instruction files. Implement {wp} within the package paths. '
                 'Return READY with PR URL, exact head and test evidence to the owner. '
                 'Do not edit program state, push to base, merge or deploy.')
        argv = ['claude', '--settings', json.dumps(settings, ensure_ascii=False), *mode, brief]
        cd = 'Set-Location -LiteralPath ' if shell == 'powershell' else 'cd -- '
    else:
        argv = ['codex', '--cd', str(directory), *read_flags(ws, module.id)]
        if meta.get('model'):
            argv += ['--model', meta['model']]
        if meta.get('effort'):
            argv += ['-c', 'model_reasoning_effort=' + json.dumps(meta['effort'])]
        argv.append(prompt)
        cd = ''
    if shell == 'powershell':
        quoted_directory = "'" + str(directory).replace("'", "''") + "'"
        action = (cd + quoted_directory + '; if ($?) { ' + shell_join(argv, shell) + ' }'
                  if cd else shell_join(argv, shell))
        return shell_join(prepare, shell) + '; if ($LASTEXITCODE -eq 0) { ' + action + ' }'
    action = cd + shlex.quote(str(directory)) + ' && ' + shlex.join(argv) if cd else shlex.join(argv)
    return shlex.join(prepare) + ' && ' + action


def native_rules():
    return ('# Pepper Orchestrator: ordinary command forms; branch protection remains required.\n'
            'prefix_rule(pattern=["gh", "pr", "merge"], decision="forbidden")\n'
            'prefix_rule(pattern=["gh", "workflow", "run"], decision="forbidden")\n'
            'prefix_rule(pattern=["gh", "release"], decision="forbidden")\n'
            'prefix_rule(pattern=["git", "push", "--force"], decision="forbidden")\n'
            'prefix_rule(pattern=["git", "push", "-f"], decision="forbidden")\n')


def reuse_rules_ok(directory):
    rules = Path(directory) / '.codex/rules/pepper-orchestrator.rules'
    return rules.is_file() and rules.read_text(encoding='utf-8') == native_rules()


def prepare_reuse(ws, wp, directory):
    """Module-owned environment setup; native client config stays protected.

    Initial owner preparation installed the rules. Reuse never rewrites .codex,
    even for identical bytes: native workspace-write protects this directory.
    The caller's runtime receipt records setup progress/unknown effects.
    """
    import runtime_commands
    def rules():
        if not reuse_rules_ok(directory):
            raise streams.StreamError('native rules missing/changed; owner preparation and reconfirmation required')
    return runtime_commands.reuse_setup(ws, wp, directory, rules)


def copy_included(source, directory):
    """Copy the files `.worktreeinclude` lists from the main checkout into a new worktree, as `claude -w`
    does (#76): only files that Git ignores in both places, never over an existing file, never through a
    symlink. Returns the copied paths; contents are never read into output or state."""
    source, directory = Path(source), Path(directory)
    include = source / '.worktreeinclude'
    if not include.is_file() or include.is_symlink():
        return []

    def git(where, *argv, stdin=None):
        return subprocess.run(['git', '-C', str(where), *argv], input=stdin, capture_output=True)
    listed = git(source, 'ls-files', '-z', '--others', '--ignored', '--exclude-from=' + str(include))
    if listed.returncode:
        raise streams.StreamError('.worktreeinclude: ' + listed.stderr.decode('utf-8', 'replace').strip())

    def usable(raw):
        name = os.fsdecode(raw)
        parts = Path(name).parts
        inside = [root.joinpath(*parts[:n]) for root in (source, directory) for n in range(1, len(parts) + 1)]
        # An ignore file would change what Git ignores in the worktree.
        return parts[0] not in ('.git', '.codex', '.pepper-worktrees') and parts[-1] != '.gitignore' and \
            not any(p.is_symlink() for p in inside) and (source / name).is_file()
    names = {raw for raw in listed.stdout.split(b'\0') if raw and usable(raw)}
    for where in (source, directory):  # A file the new branch does not ignore could be committed there.
        if names:
            ignored = git(where, 'check-ignore', '-z', '--stdin', stdin=b'\0'.join(names))
            if ignored.returncode not in (0, 1):
                raise streams.StreamError('.worktreeinclude: ' + ignored.stderr.decode('utf-8', 'replace').strip())
            names &= set(ignored.stdout.split(b'\0'))
    copied = []
    for name in sorted(os.fsdecode(n) for n in names):
        target = directory / name
        target.parent.mkdir(parents=True, exist_ok=True)
        try:
            with (source / name).open('rb') as reader, target.open('xb') as writer:
                shutil.copymode(source / name, target)  # The mode comes before the first byte.
                shutil.copyfileobj(reader, writer)
        except FileExistsError:
            continue
        copied.append(name)
    return copied


def prepare(ws, wp):
    r = ws.wp_rows().get(wp)
    if not r:
        raise streams.StreamError('unknown WP: ' + wp)
    module = ws.streams()[1][r['module']]
    p = ws.wp_path(r['wp'])
    meta = streams.wp_meta(p, module)
    branch = meta['branch']
    if not branch:
        raise streams.StreamError('WP has no work branch')
    directory = worktree(module, wp, p.stem[len(wp) + 1:], branch)
    if directory.exists():
        if streams.current_branch(directory) != branch:
            raise streams.StreamError(f'{directory}: existing worktree has the wrong branch')
    else:
        existing_branch = streams.git(module.repo.local, 'show-ref', '--verify', '--quiet', 'refs/heads/' + branch).returncode == 0
        if streams.has_remote(module.repo) and not existing_branch:
            subprocess.run(['git', '-C', str(module.repo.local), 'fetch', 'origin'], check=True)
        argv = ['git', '-C', str(module.repo.local), 'worktree', 'add']
        argv += [str(directory), branch] if existing_branch else ['-b', branch, str(directory), streams.base_ref(module.repo)]
        subprocess.run(argv, check=True)
    marker = directory / '.codex/pepper-setup.json'
    setup = json.dumps({'branch': branch, 'commands': module.repo.worktree_setup})
    if not marker.exists() or marker.read_text(encoding='utf-8') != setup:
        copy_included(module.repo.local, directory)
        for command in module.repo.worktree_setup:
            subprocess.run(command, cwd=directory, shell=True, check=True)
        state_io.atomic(marker, setup.encode())
    # Native Codex rules are additive and generated before the agent starts.
    rules = directory / '.codex/rules/pepper-orchestrator.rules'
    content = native_rules()
    if rules.exists() and rules.read_text(encoding='utf-8') != content:
        raise streams.StreamError(f'preserve changed rules: {rules}')
    state_io.atomic(rules, content.encode())
    common = streams.common_dir(directory)
    exclude = Path(common) / 'info/exclude'
    exclude.parent.mkdir(parents=True, exist_ok=True)
    with state_io.transaction(Path(common)):
        old = exclude.read_text(encoding='utf-8') if exclude.exists() else ''
        additions = ['/.codex/rules/pepper-orchestrator.rules', '/.codex/pepper-setup.json', '/.pepper-worktrees/']
        for line in additions:
            if line not in old.splitlines():
                old += ('\n' if old and not old.endswith('\n') else '') + line + '\n'
        state_io.atomic(exclude, old.encode())
    return str(directory)
