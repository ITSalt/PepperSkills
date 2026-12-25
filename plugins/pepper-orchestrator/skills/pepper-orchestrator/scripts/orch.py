#!/usr/bin/env python3
"""Workspace CLI for the single-orchestrator (hub-and-spoke) method.

Keeps program state in plain Markdown files: status.md (work packages, owner
queue, journal) and decisions.md. Every edit of an existing file goes through
safe_edit.replace_once: exactly one match, backup, size check. Standard library
plus git only, so the core runs on any agent stack.

Commands:
  init <program>                         create the workspace and orch.yaml
  new-wp <MOD> <slug>                    new work package file + status row
  set <WP> <column> <text>               edit one cell of a WP row
  journal "<event>"                      add a journal line on top
  owner add R|P "<text>"                 add an owner action or question
  owner close|drop <id> "<fact>"         close with a verified fact / drop
  queue                                  list open owner items
  decide D|A|Q "<text>"                  append a decision/assumption/question
  lint                                   workspace integrity checks
  commit "<message>"                     lint, commit the workspace, push if set
  dispatch <WP>                          checks, locks, start command, DISPATCHING
  overlap                                declared and actual path overlaps, repo checks
  lock acquire|release|list              locks on shared paths and resources
  merge add|done|list                    merge queue per repository
  worktrees                              worktrees of every repository (read-only)
  upgrade                                add 0.2.0 tables to a 0.1.0 status.md
  ready                                  pushed branches of dispatched packages (READY without messages)
  review-start <WP>                      automatic review findings, report skeleton, clone command
  model <WP> <model> --reason "..."      implementer model and effort of a package
  owner carry <id> "<reason>"            move an open owner item to backlog.md
  close --check | --apply                completion check; closeout report, state: closed
  reopen "<reason>"                      make a closed program active again
  settings <module|all|orchestrator>     Claude Code settings files of the sessions (--settings)
  verify <WP> --env test|prod            deploy run, served version, verify commands; report, status
  report --check | --apply | --status    anonymized report of a plugin defect; Issue after the owner's yes
  accept <WP> <sha> --report <path>      ACCEPTED at the reviewed revision (the SHA deliver merges)
  delivery show | set <level> <who>      delivery levels; orchestrator only with --decision D-n
  deliver --check | --apply <WP>         gates G1-G10, merge, stand, verify (trusted delivery)
  hold "<reason>" | unhold "<reason>"    stop and resume trusted delivery
  release --plan | --check | --apply     release sheet, gates P1-P7, promote, prod run, verify (production)
"""
import argparse
import datetime as dt
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import safe_edit  # noqa: E402
import session_settings  # noqa: E402
import delivery  # noqa: E402
import plugin_report  # noqa: E402
import release as prodrelease  # noqa: E402 (orch.py has its own release() of locks)
import streams  # noqa: E402
import verification  # noqa: E402
import acceptance  # noqa: E402
import state_io  # noqa: E402
import id_allocator  # noqa: E402
import project_instructions  # noqa: E402
import codex_adapter  # noqa: E402
import codex_transport  # noqa: E402
import runtime_commands  # noqa: E402
import review_policy  # noqa: E402
import program_setup  # noqa: E402

SKILL_DIR = Path(__file__).resolve().parent.parent
TEMPLATES = SKILL_DIR / 'templates'
LANGUAGES = ('en', 'ru')

STATUSES = ('DRAFT', 'READY', 'DISPATCHING', 'IN_PROGRESS', 'REVIEW', 'REVISE', 'ACCEPTED',
            'MERGED', 'TEST-APPLIED', 'DEPLOYED_TEST', 'VERIFYING', 'VERIFIED_TEST', 'PROD', 'DONE')
REASON_STATUSES = ('BLOCKED', 'CANCELLED', 'HOLD')  # HOLD (reason), 0.22.0: paused by the owner, not terminal

# Machine markers: tables are located by these comments, never by localized headings.
TABLES = {
    'wp': ('<!-- orch:wp -->', ('wp', 'module', 'title', 'status', 'session', 'pr', 'updated')),
    'owner': ('<!-- orch:owner -->', ('id', 'text', 'where', 'opened', 'closed')),
    'journal': ('<!-- orch:journal -->', ('date', 'wp', 'event', 'evidence')),
    'decisions': ('<!-- orch:decisions -->', ('id', 'date', 'text', 'source')),
    'locks': ('<!-- orch:locks -->', ('lock', 'repo', 'holder', 'since', 'waiting', 'note')),
    'merge': ('<!-- orch:merge -->', ('n', 'repo', 'wp', 'pr', 'rebase_after', 'status')),
    'backlog': ('<!-- orch:backlog -->', ('id', 'date', 'item', 'origin', 'reason')),
    'revisions': ('<!-- orch:revisions -->', ('id', 'item', 'screen', 'class', 'wp', 'status', 'source')),
    'findings': ('<!-- orch:findings -->', ('id', 'source', 'finding', 'severity', 'likelihood', 'origin', 'status',
                                            'wp', 'note')),
    'customer_questions': ('<!-- orch:customer-questions -->',
                           ('id', 'question', 'options', 'default', 'asked', 'answer', 'decision')),
    'deliveries': ('<!-- orch:deliveries -->', ('date', 'wp', 'pr', 'merge_sha', 'stand_run', 'stand_verify',
                                                'prod_run', 'prod_verify', 'rollback', 'note')),
    'releases': ('<!-- orch:releases -->', ('date', 'sheet', 'repo', 'backup', 'promote', 'prod_sha', 'prod_run',
                                            'prod_verify', 'rollback')),
    'release': ('<!-- orch:release -->', ('wp', 'repo', 'module', 'stand_sha', 'migrations', 'pr')),
    'promote': ('<!-- orch:promote -->', ('repo', 'source', 'target', 'sha', 'method')),
}
SETTABLE = ('title', 'status', 'session', 'pr')

SECRET_PATTERNS = [
    re.compile(r'-----BEGIN [A-Z ]*PRIVATE KEY-----'),
    re.compile(r'\bAKIA[0-9A-Z]{16}\b'),
    re.compile(r'\bgh[pousr]_[A-Za-z0-9]{30,}\b'),
    re.compile(r'\bgithub_pat_[A-Za-z0-9_]{40,}'),
    re.compile(r'\bsk-[A-Za-z0-9_-]{20,}'),
    re.compile(r'\bxox[abprs]-[A-Za-z0-9-]{10,}'),
    re.compile(r'\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}'),
    re.compile(r'\b[a-z][a-z0-9+.-]*://[^/\s:@<>]+:[^/\s@<>]+@'),
    re.compile(r'(?i)(?<![A-Za-z0-9])[A-Za-z_]*(?:password|passwd|secret|api[_-]?key|access[_-]?token)\s*[:=]\s*'
               r'[\'"]?(?![<$({])[^\s\'"`<>{}|]{8,}'),
]


class OrchError(Exception):
    pass


# ---------------------------------------------------------------- YAML subset

def _strip_comment(line):
    quote = None
    for i, ch in enumerate(line):
        if quote:
            if ch == quote:
                quote = None
        elif ch in '\'"':
            quote = ch
        elif ch == '#' and (i == 0 or line[i - 1] in ' \t'):
            return line[:i].rstrip()
    return line.rstrip()


def _split_flow(text):
    items, depth, quote, current = [], 0, None, ''
    for ch in text:
        if quote:
            current += ch
            if ch == quote:
                quote = None
            continue
        if ch in '\'"':
            quote = ch
        elif ch in '[{':
            depth += 1
        elif ch in ']}':
            depth -= 1
        elif ch == ',' and depth == 0:
            items.append(current.strip())
            current = ''
            continue
        current += ch
    if current.strip():
        items.append(current.strip())
    return items


def _split_key(text):
    """Split 'key: value' outside quotes; return None when there is no key."""
    quote = None
    for i, ch in enumerate(text):
        if quote:
            if ch == quote:
                quote = None
        elif ch in '\'"':
            quote = ch
        elif ch == ':' and (i + 1 == len(text) or text[i + 1] == ' '):
            return text[:i].strip().strip('\'"'), text[i + 1:].strip()
    return None


def _scalar(text):
    text = text.strip()
    if text.startswith('[') and text.endswith(']'):
        return [_scalar(item) for item in _split_flow(text[1:-1])]
    if text.startswith('{') and text.endswith('}'):
        result = {}
        for item in _split_flow(text[1:-1]):
            pair = _split_key(item)
            if pair is None:
                raise OrchError(f'orch.yaml: invalid flow mapping item: {item}')
            result[pair[0]] = _scalar(pair[1])
        return result
    if len(text) >= 2 and text[0] == text[-1] == '"':
        try:
            return json.loads(text)
        except ValueError:
            return text[1:-1]
    if len(text) >= 2 and text[0] == text[-1] == "'":
        return text[1:-1].replace("''", "'")
    if text in ('', '~', 'null'):
        return None
    if text in ('true', 'false'):
        return text == 'true'
    if re.fullmatch(r'-?\d+', text):
        return int(text)
    return text


def parse_yaml(source):
    """Parse the orch.yaml subset: block maps/lists, flow lists/maps, scalars."""
    lines = []
    for number, raw in enumerate(source.splitlines(), 1):
        if '\t' in raw[:len(raw) - len(raw.lstrip())]:
            raise OrchError(f'orch.yaml:{number}: tabs are not allowed for indentation')
        content = _strip_comment(raw)
        if content.strip():
            lines.append((len(content) - len(content.lstrip(' ')), content.strip(), number))

    def block(i, indent):
        if i >= len(lines):
            return None, i
        if lines[i][1].startswith('- ') or lines[i][1] == '-':
            return seq(i, lines[i][0])
        return mapping(i, lines[i][0])

    def mapping(i, indent):
        result = {}
        while i < len(lines) and lines[i][0] == indent:
            _, text, number = lines[i]
            pair = _split_key(text)
            if pair is None or text.startswith('- '):
                raise OrchError(f'orch.yaml:{number}: expected "key: value"')
            key, value = pair
            i += 1
            if value:
                result[key] = _scalar(value)
            elif i < len(lines) and (lines[i][0] > indent or
                                     (lines[i][0] == indent and lines[i][1].startswith('- '))):
                result[key], i = block(i, lines[i][0])
            else:
                result[key] = None
        if i < len(lines) and lines[i][0] > indent:
            raise OrchError(f'orch.yaml:{lines[i][2]}: unexpected indentation')
        return result, i

    def seq(i, indent):
        result = []
        while i < len(lines) and lines[i][0] == indent and (
                lines[i][1].startswith('- ') or lines[i][1] == '-'):
            _, text, number = lines[i]
            rest = text[1:].strip()
            if not rest:
                value, i = block(i + 1, indent + 2)
                result.append(value)
                continue
            pair = _split_key(rest) if not rest.startswith(('[', '{', '"', "'")) else None
            if pair is None:
                result.append(_scalar(rest))
                i += 1
                continue
            # "- key: value" opens a mapping whose other keys sit at indent + 2.
            item_indent = indent + 2
            lines[i] = (item_indent, rest, number)
            value, i = mapping(i, item_indent)
            result.append(value)
        return result, i

    if not lines:
        return {}
    value, i = block(0, lines[0][0])
    if i != len(lines):
        raise OrchError(f'orch.yaml:{lines[i][2]}: could not parse')
    if not isinstance(value, dict):
        raise OrchError('orch.yaml: top level must be a mapping')
    return value


# ---------------------------------------------------------------- workspace

def today():
    """Calendar date in UTC, the same zone as the journal."""
    return dt.datetime.now(dt.timezone.utc).date().isoformat()


def now_utc():
    return dt.datetime.now(dt.timezone.utc).strftime('%Y-%m-%d %H:%MZ')


def cell(text):
    """One table cell: single line, escaped pipes, no machine marker lookalikes."""
    text = ' '.join(str(text).split()).replace('|', '\\|').replace('<!--', '&lt;!--')
    return text or '—'


def row(values):
    return '| ' + ' | '.join(cell(v) for v in values) + ' |'


def split_row(line):
    parts = re.split(r'(?<!\\)\|', line.strip())
    if len(parts) < 3 or parts[0].strip() or parts[-1].strip():
        return None
    return [p.strip() for p in parts[1:-1]]


def find_nested_configs(cwd, depth=4):
    """orch.yaml files up to depth levels below cwd (in-repo workspaces such as docs/orchestration/x)."""
    found = []
    for dirpath, dirnames, filenames in os.walk(cwd):
        rel = Path(dirpath).relative_to(cwd)
        dirnames[:] = [d for d in dirnames if not d.startswith('.') and d != 'node_modules'
                       and len(rel.parts) < depth]
        if 'orch.yaml' in filenames and rel.parts:
            found.append(Path(dirpath) / 'orch.yaml')
    return sorted(found)


def find_workspace(explicit=None):
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if not (path / 'orch.yaml').is_file():
            raise OrchError(f'no orch.yaml in {path}')
        return path
    env = os.environ.get('ORCH_WORKSPACE')
    if env:
        return find_workspace(env)
    cwd = Path.cwd().resolve()
    for parent in [cwd, *cwd.parents]:
        if (parent / 'orch.yaml').is_file():
            return parent
    candidates = sorted(cwd.glob('features/*/orch.yaml')) or find_nested_configs(cwd)
    if len(candidates) > 1:  # closed programs are never picked automatically among several
        active = [c for c in candidates if parse_yaml(c.read_text(encoding='utf-8')).get('state') != 'closed']
        candidates = active or candidates
    if len(candidates) == 1:
        return candidates[0].parent
    if candidates:
        names = ', '.join(str(c.parent.relative_to(cwd)) for c in candidates)
        raise OrchError(f'several workspaces found ({names}); pass --workspace')
    raise OrchError('workspace not found: run inside it, set ORCH_WORKSPACE or pass --workspace')


class Workspace:
    def __init__(self, root):
        self.root = Path(root)
        self.config = parse_yaml((self.root / 'orch.yaml').read_text(encoding='utf-8'))
        self.status = self.root / 'status.md'
        self.decisions = self.root / 'decisions.md'
        self.wp_dir = self.root / 'work-packages'

    @property
    def tag(self):
        return str(self.config.get('tag') or self.config.get('program', 'ORCH')).upper()

    def modules(self):
        modules = self.config.get('modules') or []
        return {str(m.get('id')).lower(): m for m in modules if isinstance(m, dict)}

    def streams(self):
        """(repos, modules, errors) with the 0.1.0 form mapped to implicit repositories.

        Resolved once per Workspace so that Repo objects compare by identity."""
        if not hasattr(self, '_streams'):
            self._streams = streams.resolve(self.config, base_dir=self.git_top)
        return self._streams[:3]

    def stream_warnings(self):
        self.streams()
        return self._streams[3]

    @property
    def closed(self):
        return self.config.get('state') == 'closed'

    def require_open(self, action):
        if self.closed:
            raise OrchError(f'program {self.config.get("program")} is closed: {action} is not allowed. A new goal is '
                            'a new program (init); to continue this one, reopen "<reason>"')

    @property
    def git_top(self):
        if not hasattr(self, '_git_top'):
            self._git_top = streams.git_toplevel(self.root) or self.root.resolve()
        return self._git_top

    @property
    def in_repo(self):
        return self.config.get('workspace_mode') == 'in-repo'

    @property
    def workspace_branch(self):
        return str(self.config.get('workspace_branch') or f'orch/{self.config.get("program", "program")}')

    @property
    def lang(self):
        lang = self.config.get('owner_language')
        return lang if lang in LANGUAGES else 'en'

    @property
    def coordinator(self):
        program = self.config.get('program', 'program')
        return self.config.get('coordinator_session') or f'{program}-coord'

    def has_table(self, path, name):
        return path.is_file() and TABLES[name][0] in path.read_text(encoding='utf-8')

    def wp_rows(self):
        return {plain_id(r['wp']): r for r in self.table(self.status, 'wp')[2]}

    def wp_files(self, rows):
        files = {}
        for item in rows:
            wp = plain_id(item['wp'])
            path = self.wp_path(item['wp'])
            if path and self.wp_dir in path.parents:
                files[path.resolve()] = wp
            elif path is None:
                for candidate in self.wp_dir.glob(wp + '-*.md'):
                    with candidate.open(encoding='utf-8') as package:
                        if package.readline().startswith(f'# {wp} '):
                            files[candidate.resolve()] = wp
        return files

    def wp_path(self, row_value):
        link = re.match(r'^\[[^\]]+\]\(([^)]+)\)$', row_value)
        return self.root / link.group(1) if link else None

    # -- tables

    def table(self, path, name):
        """Return (block_text, header_cells, rows) for the marked table in path."""
        marker, columns = TABLES[name]
        text = path.read_text(encoding='utf-8')
        if text.count(marker) != 1:
            raise OrchError(f'{path.name}: expected exactly one {marker}')
        start = text.index(marker)
        lines = text[start:].split('\n')
        block = [lines[0]]
        for line in lines[1:]:
            if line.startswith('|'):
                block.append(line)
            else:
                break
        if len(block) < 3:
            raise OrchError(f'{path.name}: table after {marker} needs a header and separator')
        header = split_row(block[1])
        if header is None or len(header) != len(columns):
            raise OrchError(f'{path.name}: table {name} must have {len(columns)} columns')
        rows = []
        for line in block[3:]:
            cells = split_row(line)
            if cells is None or len(cells) != len(columns):
                raise OrchError(f'{path.name}: malformed row in table {name}: {line}')
            rows.append(dict(zip(columns, cells)))
        return '\n'.join(block), header, rows

    def rewrite_table(self, path, name, transform):
        with state_io.transaction(self.root):
            block, _, _ = self.table(path, name)
            lines = block.split('\n')
            head, body = lines[:3], lines[3:]
            new_body = transform(body)
            safe_edit.replace_once(path, block, '\n'.join(head + new_body))

    def journal(self, event, wp='—', evidence='—'):
        line = row([now_utc(), wp, event, evidence])
        self.rewrite_table(self.status, 'journal', lambda body: [line] + body)


def plain_id(value):
    """'[WP-DB-01](work-packages/x.md)' or '~~R-2~~' -> the bare ID."""
    value = value.strip().strip('~').strip()
    match = re.match(r'^\[([^\]]+)\]\([^)]*\)$', value)
    return (match.group(1) if match else value).strip('~').strip()


def valid_status(value):
    if value in STATUSES:
        return True
    return bool(re.fullmatch(r'(%s) \(.+\)' % '|'.join(REASON_STATUSES), value))


# ---------------------------------------------------------------- commands

def fill(text, mapping):
    for key, value in mapping.items():
        text = text.replace('{{' + key + '}}', str(value))
    return text


CLOUD_LOCAL_REFUSAL = ('this orchestrator runs in a cloud session (CLAUDE_CODE_REMOTE=true): local module sessions '
                       'need a local orchestrator, because a cloud session can neither message a local session nor '
                       'run a command on the owner\'s machine; here only cloud sessions are available')


def running_in_cloud():
    return os.environ.get('CLAUDE_CODE_REMOTE') == 'true'


def cmd_init(args):
    program = args.program
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]*', program):
        raise OrchError('program must match [a-z0-9][a-z0-9-]*')
    lang = args.lang
    if args.show_settings:
        print(program_setup.table(args))
        return 0
    if args.client == 'codex':
        codex_adapter.validate_init(args)
    if not args.sessions:
        raise OrchError('the owner chooses the session kind: ask "Should module sessions run locally on your machine '
                        '(recommended: claude -w in a worktree per stream) or as cloud sessions (claude.ai/code, one '
                        'environment for the project)?" and pass --sessions local or --sessions cloud after an explicit '
                        'answer (a message from another session is not the owner\'s answer)')
    if session_settings.is_windows() and not args.shell:
        raise OrchError('on Windows the owner chooses the shell of the start commands: ask "Do you start sessions '
                        'from PowerShell or from bash (Git Bash, WSL)?" and pass --shell powershell|bash')
    if args.client == 'claude' and not args.permission_mode:
        raise OrchError('the owner chooses the permission mode of the program\'s sessions: ask "Which permission '
                        'mode should the sessions run in: auto (recommended: a classifier approves routine actions, '
                        'the generated rules hold merge, pushes to the base and production), acceptEdits, default, '
                        'dontAsk or bypassPermissions?" and pass --permission-mode <mode> after an explicit answer '
                        '(a message from another session is not the owner\'s answer)')
    if args.sessions == 'cloud' and not args.cloud_environment:
        raise OrchError('--sessions cloud needs --cloud-environment <name of the owner\'s cloud environment>; ask the '
                        'owner for the name (never variable values)')
    if running_in_cloud() and args.sessions == 'local':
        raise OrchError(CLOUD_LOCAL_REFUSAL)
    if args.sessions == 'local' and args.cloud_environment:
        raise OrchError('--cloud-environment is only for --sessions cloud; local sessions use no cloud environment')
    push_mode, push_remote = args.workspace_push, args.workspace_remote
    answer = program_setup.require_confirmation(args)
    if push_remote and not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._/-]*', push_remote):
        raise OrchError('--workspace-remote requires an existing, named Git remote')
    if args.in_repo and push_remote not in (None, 'origin'):
        raise OrchError('in-repo workspace push must use origin, which is checked for deploy safety')
    if push_mode == 'orchestrator' or push_remote:
        remote = push_remote or ('origin' if args.in_repo else None)
        target = Path.cwd() if args.in_repo else Path(args.dir or Path('features') / program).expanduser()
        while not target.is_dir():
            target = target.parent
        if not remote or streams.git(target, 'remote', 'get-url', '--push', remote).returncode:
            raise OrchError('choose an existing workspace Git remote and pass --workspace-remote NAME before init')
        push_remote = remote
    in_repo = in_repo_setup(args, program) if args.in_repo else None
    root = in_repo['root'] if in_repo else Path(args.dir or Path('features') / program).expanduser()
    with state_io.transaction(root):
        if root.exists() and any(not p.is_dir() for p in root.rglob('*')):
            raise OrchError(f'{root} exists and is not empty')
    repos = [in_repo['repo']] if in_repo else []
    for spec in args.repo or []:
        match = re.fullmatch(r'([a-z0-9][a-z0-9-]*)=([^@]+)(?:@(.+))?', spec)
        if not match:
            raise OrchError(f'--repo must be id=PATH[@BASE]: {spec}')
        prefix = streams.detect_branch_prefix(match.group(2))
        repos.append({'id': match.group(1), 'path': match.group(2), 'base': match.group(3) or 'main',
                      'branch_prefix': prefix, 'detected': prefix is not None})
    repo_ids = {r['id'] for r in repos}
    areas = []
    for kind, specs in (('area', args.area or []), ('domain', args.domain or [])):
        for spec in specs:
            match = re.fullmatch(r'([a-z0-9][a-z0-9-]*)=([a-z0-9][a-z0-9-]*):(.+)', spec)
            if not match or match.group(2) not in repo_ids:
                raise OrchError(f'--{kind} must be id=REPO_ID:GLOB[,GLOB...] with a --repo id: {spec}')
            areas.append({'id': match.group(1), 'kind': kind, 'repo': match.group(2),
                          'paths': streams.split_top(match.group(3)),
                          'session': f'{program}-{match.group(1)}'})
    parent = root.resolve().parent
    while not parent.exists():
        parent = parent.parent
    top = streams.git_toplevel(parent)
    conflict = streams.module_repo_conflict(
        parent, [streams.Repo(r, program=program, base_dir=top) for r in repos] +
        [streams.Repo({'id': m, 'path': spec.split('=', 1)[1].split('@')[0]}, program=program)
         for spec in args.module or [] for m in [spec.split('=', 1)[0]] if '=' in spec])
    if conflict:
        raise OrchError(conflict)
    for a in areas:
        for pattern in a['paths']:
            try:
                streams.expand_braces(pattern)
            except streams.StreamError as error:
                raise OrchError(f'--{a["kind"]} {a["id"]}: {error}')
    tag = (args.tag or program.split('-')[0]).upper()
    title = args.title or program
    base = {'PROGRAM': program, 'PROGRAM_TITLE': title, 'TAG': tag, 'LANG': lang,
            'COORDINATOR': f'{program}-coord', 'DATE': today(),
            'WORKSPACE': str(root.resolve()), 'PERMISSION_MODE': args.permission_mode}
    modules = []
    for spec in args.module or []:
        match = re.fullmatch(r'([a-z0-9][a-z0-9-]*)=([^@]+)(?:@(.+))?', spec)
        if not match:
            raise OrchError(f'--module must be id=REPO[@BASE]: {spec}')
        modules.append({'id': match.group(1), 'repo': match.group(2),
                        'base': match.group(3) or 'main', 'session': f'{program}-{match.group(1)}'})
    source = TEMPLATES / lang
    files = {
        'README.md': source / 'README.md',
        'PLAN.md': source / 'PLAN.md',
        'status.md': source / 'status.md',
        'decisions.md': source / 'decisions.md',
        'orchestration/protocol.md': source / 'protocol.md',
        'work-packages/_TEMPLATE.md': source / 'work-package.md',
        'bugs/_TEMPLATE.md': source / 'bug.md',
        'orchestration/bootstrap-prompt.md': source / 'bootstrap-prompt.md',
    }
    module_rows = '\n'.join([row([m['id'], m['repo'], m['base'], m['session']]) for m in modules] +
                            [row([a['id'], a['repo'] + ' (' + a['kind'] + ')',
                                  ', '.join(a['paths']), a['session']]) for a in areas])
    config_text = render_config(base, modules, repos, areas, in_repo, args.sessions, args.cloud_environment)
    if args.client == 'codex':
        config_text = codex_adapter.init_config(args) + re.sub(r'(?m)^permission_mode: .*\n', '', config_text)
        config_text = config_text.replace('branch_prefix: ' + program + '/', 'branch_prefix: codex/')
    if push_mode:
        value = 'true' if push_mode == 'orchestrator' else 'false'
        config_text = re.sub(r'(?m)^push_after_milestone: .*$', f'push_after_milestone: {value}', config_text)
        if push_remote:
            config_text += '\nworkspace_push_remote: ' + json.dumps(push_remote) + '\n'
    if args.client == 'claude' and args.continuation:
        config_text += f'\ncontinuation: {args.continuation}\n'
    config_text += program_setup.config_text(args)
    with state_io.transaction(root):
        if root.exists() and any(not p.is_dir() for p in root.rglob('*')):
            raise OrchError(f'{root} became nonempty during init; retry')
        for rel, template in files.items():
            text = template.read_text(encoding='utf-8')
            text = text.replace('{{MODULE_ROWS}}\n', module_rows + '\n' if module_rows else '')
            text = fill(text, base)
            if args.client == 'codex' and rel == 'orchestration/bootstrap-prompt.md':
                text = ('# Codex coordinator bootstrap\n\nRead README.md, PLAN.md, orch.yaml, status.md, '
                        'decisions.md and protocol.md. Use the Codex adapter. Coordinate independent '
                        'module sessions with the saved automatic/manual continuation choice. '
                        'Run orch.py settings all and use its generated Codex start command.\n')
            safe_edit.create(root / rel, text)
        if args.sessions == 'local':
            scope = id_allocator.new_scope()
            id_allocator.register(scope, {})
            config_text += '\nnumbering:\n  scope: ' + scope + '\n  version: 1\n'
        if args.shell and args.shell != 'bash':
            if args.client == 'claude':
                config_text = config_text.replace('\npermission_mode: ', f'\nshell: {args.shell}\npermission_mode: ', 1)
            else:
                config_text = config_text.replace('client: codex\n', f'client: codex\nshell: {args.shell}\n', 1)
        safe_edit.create(root / 'orch.yaml', config_text)
        safe_edit.create(root / '.gitignore', safe_edit.BACKUP_DIR_NAME + '/\n' +
                         session_settings.SETTINGS_DIR + '/*.local.json\n')
        ws = Workspace(root)
        settings_decision = next_id([], 'D', ws)  # D-1; allocated, so the next decision is D-2.
        ws.rewrite_table(ws.decisions, 'decisions', lambda body: body + [
            row([settings_decision, today(), program_setup.decision_text(args, answer), 'the owner at init'])])
        ws.journal(f'workspace created ({lang})', evidence='orch.py init')
        ws.journal('program settings confirmed by the owner', evidence='D-1')
        ws.journal(f'session kind: {args.sessions}' + (f', environment {args.cloud_environment}' if args.cloud_environment
                                                       else '') + ', confirmed by the owner', evidence='orch.py init')
        if push_mode:
            ws.journal(f'workspace push: {push_mode}, remote: {push_remote or "unconfigured"}', evidence='orch.py init')
        if args.client == 'claude':
            if args.continuation:
                ws.journal(f'continuation: {args.continuation}, confirmed by the owner', evidence='orch.py init')
            ws.journal(f'permission mode: {args.permission_mode}, confirmed by the owner', evidence='orch.py init')
        else:
            settings = ws.config['codex']
            ws.journal(f"owner confirmed {settings['sandbox_mode']}/{settings['approval_policy']}; "
                       f"continuation {args.continuation}; allowed CLI {', '.join(args.agent_cli)}; "
                       f"implement {args.implement_cli}, review {args.review_cli}", evidence='orch.py init --client codex')
        print(f'workspace: {root}')
        for line in write_settings(ws, 'all'):
            print(line)
        for proposal in (worktreeinclude_proposals(ws) if args.client == 'claude' else []):
            cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='P', text=proposal,
                                         where='orch.py init', quiet=True))
            print(f'owner question: {proposal}')
    if args.client == 'codex':
        choice = ws.config.get('continuation', 'undecided')
        print(f'continuation: {choice}; running: false')
        if choice == 'undecided':
            print('Ask the owner whether to continue automatically after plan approval or wait for a launch command.')
        print(f'Next in this chat: plan the program at {root}; then approve its plan and start ready packages.')
    if not running_in_cloud():
        print(orchestrator_start(ws))
    if in_repo and in_repo['override']:
        ws.journal(f'deploy check overridden by {in_repo["override"]}', evidence='orch.py init --in-repo')
    if in_repo:
        print(f'in-repo workspace on branch {in_repo["branch"]}, directory {in_repo["dir"]}')
        for note in in_repo['notes']:
            print(f'deploy check: {note}')
    for warning in lint_warnings(ws):
        print(f'warning: {warning}')
    note = program_setup.production_note(args, [r['id'] for r in repos] + [m['id'] for m in modules])
    if note:
        print(f'note: {note}')
    for r in repos:
        if not r['detected']:
            print(f'note: repo {r["id"]}: branch_prefix not found in the repository convention; '
                  f'set to {program}/ - confirm with the owner')
    return 0


def orchestrator_start(ws):
    """Start command of the orchestrator session with its settings file, and the /config alternative."""
    if ws.config.get('client') == 'codex':
        import shlex
        return 'orchestrator start command:\n' + codex_adapter.shell_join([
            'codex', '--cd', str(ws.root.resolve()), *codex_adapter.read_flags(ws, 'orchestrator'),
            'Use Pepper Orchestrator in this program. Read status.md, orch.yaml and both project instruction files. '
            'Coordinate module sessions; do not edit their code. Check session capabilities before sending tasks.'], ws.config.get('shell'))
    mode = ws.config.get('permission_mode')
    rel = f'{session_settings.SETTINGS_DIR}/{session_settings.ORCHESTRATOR}.json'
    command = session_settings.shell_command(
        f'cd {shlex_quote(session_settings.command_path(ws.root.resolve()))} && claude --name {ws.coordinator}'
        + (f' --permission-mode {mode}' if mode else '') + f' --settings {rel}', ws.config.get('shell'))
    return (f'orchestrator start command (session name {ws.coordinator}):\n{command}\n'
            'alternative for message delivery in every session of the owner: /config -> "Messages from your '
            'other sessions" -> accept (user settings). Without accept, messages between sessions of different '
            'permission classes wait for approval and are dropped after 5 minutes.')


def write_settings(ws, target):
    """Write orchestration/settings/<name>.json for local modules and the orchestrator; returns report lines.

    Idempotent: an unchanged file is only touched (newer than orch.yaml). <name>.local.json is never touched."""
    if ws.config.get('client') == 'codex':
        return codex_adapter.write_settings(ws, target)
    _, modules, errors = ws.streams()
    if errors:
        raise OrchError('fix orch.yaml first: ' + '; '.join(errors))
    names = sorted(modules) if target == 'all' else [] if target == session_settings.ORCHESTRATOR else [target]
    for name in names:
        if name not in modules:
            raise OrchError(f'unknown module {name!r} (orch.yaml modules: {", ".join(sorted(modules)) or "none"})')
    outputs, lines = build_settings(ws, names, target in ('all', session_settings.ORCHESTRATOR))
    for name, data in outputs:
        problems = session_settings.settings_errors(data)
        if problems:
            raise OrchError(f'settings {name}: ' + '; '.join(problems))
        path = session_settings.settings_path(ws.root, name)
        text = session_settings.render(data)
        if path.is_file() and path.read_text(encoding='utf-8') == text:
            os.utime(path)
            lines.append(f'settings {name}: unchanged ({path})')
            continue
        if path.exists():
            safe_edit.replace_once(path, path.read_text(encoding='utf-8'), text)
        else:
            safe_edit.create(path, text)
        lines.append(f'settings {name}: written ({path})')
    return lines


def build_settings(ws, names, orchestrator=True):
    """([(name, settings dict)], report lines) for the given local modules and the orchestrator."""
    repos, modules, _ = ws.streams()
    lines, outputs = [], []
    for name in names:
        module = modules[name]
        if module.cloud:
            lines.append(f'settings {name}: skipped (cloud sessions: permissions come from the cloud environment)')
            continue
        try:
            data, notes = session_settings.module_settings(ws.config, ws.root, module, ws.in_repo, SKILL_DIR)
        except session_settings.PathError as error:
            raise OrchError(f'settings {name}: {error}')
        outputs.append((name, data))
        lines.extend(f'settings {name}: note: {n}' for n in notes)
    if orchestrator:
        try:
            outputs.append((session_settings.ORCHESTRATOR, session_settings.orchestrator_settings(
                ws.config, ws.root, modules, repos, SKILL_DIR, ws.workspace_branch if ws.in_repo else None)))
        except session_settings.PathError as error:
            raise OrchError(f'settings {session_settings.ORCHESTRATOR}: {error}')
    return outputs, lines


def settings_warnings(ws):
    """Missing or stale settings files (content differs from what `settings` writes now)."""
    _, modules, errors = ws.streams()
    if errors:
        return []
    if ws.config.get('client') == 'codex':
        result = []
        for name in [*modules, 'orchestrator']:
            try:
                codex_adapter.read_flags(ws, name)
            except (streams.StreamError, ValueError) as e:
                result.append(str(e))
        return result
    warnings = []
    try:
        outputs, _ = build_settings(ws, sorted(modules))
    except (OrchError, streams.StreamError, ValueError):
        return []
    for name, data in outputs:
        path = session_settings.settings_path(ws.root, name)
        rel = path.relative_to(ws.root)
        if not path.is_file():
            if name == session_settings.ORCHESTRATOR:
                warnings.append(f'{rel} is missing: run orch.py settings all, then start the orchestrator with '
                                f'--settings {rel} (see init.md)')
            else:
                warnings.append(f'{rel} is missing: dispatch of module {name} refuses until orch.py settings all '
                                '(or pass --no-settings for the pre-0.6.0 start command)')
        elif path.read_text(encoding='utf-8') != session_settings.render(data):
            warnings.append(f'{rel} is older than orch.yaml or the plugin (differs from what orch.py settings '
                            'writes now): run orch.py settings all' +
                            ('; restart the orchestrator with it' if name == session_settings.ORCHESTRATOR else ''))
    return warnings


def cmd_settings(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('settings')
    for line in write_settings(ws, args.target.lower()):
        print(line)
    if ws.config.get('client') == 'codex':
        print('Codex uses launch arguments, native agent files and existing user/project configuration.')
        return 0
    if not ws.config.get('permission_mode'):
        print('note: orch.yaml has no permission_mode: ask the owner (auto recommended) and add '
              '`permission_mode: <mode>`; dispatch then adds --permission-mode')
    print(f'owner changes go to {session_settings.SETTINGS_DIR}/<name>.local.json, which settings never touches '
          'and dispatch never passes: merge them into the generated rules by hand or into your own settings')
    return 0


def worktreeinclude_proposals(ws):
    """P-n texts: a .worktreeinclude for each local repository with worktree streams that has none."""
    _, modules, _ = ws.streams()
    seen, out = set(), []
    for module in modules.values():
        repo = module.repo
        if module.cloud or not module.worktree_mode or repo.key in seen or not repo.local.is_dir():
            continue
        seen.add(repo.key)
        if (repo.local / '.worktreeinclude').exists():
            continue
        listed = streams.git(repo.local, 'ls-files', '--others', '--ignored', '--exclude-standard', '--directory')
        found = [f for f in listed.stdout.split('\n') if f and re.search(r'(^|/)\.env(\.[^/]+)?$', f)
                 and not session_settings.SAMPLE_ENV.search(f)]
        content = ', '.join(found) if found else '.env, .env.local'
        out.append(f'Repository {repo.id}: add `.worktreeinclude` in its root (a change of the project, made by a '
                   f'package there) so that every new worktree gets the gitignored files it needs: {content} '
                   '(gitignore syntax, one pattern per line; directories as dir/**). Recommend (a) yes: sessions '
                   'then never copy secrets or settings themselves')
    return out


def in_repo_setup(args, program):
    """In-repo workspace: branch orch/<program> of the current repository, in a directory every
    push workflow ignores, judged from the workflows of the ref that will be pushed. Unknown
    workflow forms and unsafe directories are refused unless the owner decided otherwise
    (--deploy-override D-n). Switches the checkout only after every check passed."""
    top = streams.git_toplevel(Path.cwd())
    if top is None:
        raise OrchError('--in-repo must run inside the repository checkout')
    branch = f'orch/{program}'
    override = args.deploy_override
    if override and not re.fullmatch(r'D-\d+', override):
        raise OrchError('--deploy-override takes the owner decision id, for example D-3')
    if streams.git(top, 'remote', 'get-url', 'origin').returncode:
        raise OrchError('--in-repo needs an origin remote: the workspace branch is pushed there')
    fetched = streams.git(top, 'fetch', '-q', '--prune', 'origin')
    if fetched.returncode:
        raise OrchError(f'git fetch origin failed: {fetched.stderr.strip()}')
    base = args.base
    if not base:
        head = streams.git(top, 'symbolic-ref', '--short', 'refs/remotes/origin/HEAD')
        base = head.stdout.strip().split('/', 1)[-1] if head.returncode == 0 and head.stdout.strip() else 'main'
    remote_branch = streams.ref_exists(top, f'origin/{branch}')
    ref = f'origin/{branch}' if remote_branch else f'origin/{base}'
    if not streams.ref_exists(top, ref):
        raise OrchError(f'neither origin/{branch} nor origin/{base} exists: nothing to judge the deploy by')
    candidates, notes, refusals, any_dir = streams.deploy_safe_dirs(top, branch, program, ref)
    if refusals and not override:
        where = (f'--deploy-override D-n (the workspace then goes to {candidates[0]}, the first directory the '
                 'readable workflows ignore) or --deploy-override D-n --dir <directory>' if candidates else
                 '--deploy-override D-n together with --dir <directory>: no readable workflow leaves a directory '
                 'known to be safe')
        raise OrchError('the deploy check cannot tell whether workspace commits would start a workflow: '
                        + '; '.join(refusals) + f'. {streams.DEPLOY_FORMS}. Ask the owner; after a '
                        f'recorded decision pass {where}')
    if args.dir:
        rel = os.path.normpath(os.path.relpath(Path(args.dir).expanduser().resolve(), top))
        if rel.startswith('..'):
            raise OrchError(f'--dir {args.dir} is outside the repository')
        if not streams.dir_is_safe(rel, candidates, any_dir) and not override:
            raise OrchError(f'{rel} is not a non-hidden directory that every push workflow ignores '
                            f'(safe: {", ".join(candidates) or "none"}); ask the owner, then pass '
                            '--deploy-override D-n with the recorded decision')
    else:
        if not candidates:
            reasons = ('no non-hidden directory is ignored by every push workflow '
                       f'({"; ".join(notes) or "no readable push workflow"})')
            if refusals:
                reasons = ('the deploy check cannot verify ' + '; '.join(refusals) + ', and ' + reasons)
            raise OrchError(f'{reasons}; ask the owner where the workspace may live, then pass --dir <directory>'
                            + (' (with --deploy-override D-n, already given)' if override else
                               ' (and --deploy-override D-n if the owner accepts an unverifiable check)'))
        if not any_dir and not override and not candidates[0].startswith('docs/'):
            raise OrchError(f'no docs/ directory is ignored by the deploy; candidates: {", ".join(candidates)}. '
                            'Ask the owner which one to use, then pass --dir')
        rel = candidates[0]
    if remote_branch and not streams.git(top, 'cat-file', '-e', f'{ref}:{rel}/orch.yaml').returncode:
        raise OrchError(f'a workspace already exists in {rel} on {ref}: switch to {branch} and resume')
    target = top / rel
    if target.exists() and any(target.iterdir()):
        raise OrchError(f'{target} exists and is not empty')
    current = streams.current_branch(top)
    if current != branch:
        if streams.git(top, 'status', '--porcelain').stdout.strip():
            raise OrchError(f'the checkout has uncommitted changes; cannot switch to {branch}')
        if streams.ref_exists(top, branch):
            switch = ['switch', '-q', branch]
        elif remote_branch:
            switch = ['switch', '-q', '-c', branch, '--track', f'origin/{branch}']
        else:
            switch = ['switch', '-q', '--no-track', '-c', branch, f'origin/{base}']  # never track the base
        result = streams.git(top, *switch)
        if result.returncode:
            raise OrchError(f'git {" ".join(switch)} failed: {result.stderr.strip()}')
    if refusals or (args.dir and not streams.dir_is_safe(rel, candidates, any_dir)):
        notes.append(f'deploy check overridden by owner decision {override}: {"; ".join(refusals) or rel}')
    prefix = streams.detect_branch_prefix(str(top))
    repo = {'id': args.in_repo, 'path': '.', 'base': base, 'branch_prefix': prefix,
            'detected': prefix is not None}
    return {'root': target, 'dir': rel, 'branch': branch, 'repo': repo, 'notes': notes,
            'override': override if (refusals or args.dir and not streams.dir_is_safe(rel, candidates, any_dir)) else None}


def yaml_list(values):
    return '[' + ', '.join(json.dumps(v, ensure_ascii=False) for v in values) + ']'


def render_config(base, modules, repos=(), areas=(), in_repo=None, sessions=None, cloud_environment=None):
    title = json.dumps(base['PROGRAM_TITLE'], ensure_ascii=False)
    text = fill((TEMPLATES / 'orch.yaml').read_text(encoding='utf-8'),
                {**base, 'PROGRAM_TITLE_YAML': title})
    if sessions:
        env = f'cloud_environment: {json.dumps(cloud_environment, ensure_ascii=False)}\n' if cloud_environment else ''
        text = text.replace('sessions: local\n', f'sessions: {sessions}\n{env}', 1)
    if in_repo:
        text = text.replace('workspace_mode: separate\n',
                            'workspace_mode: in-repo\n'
                            f'workspace_branch: {in_repo["branch"]}\n'
                            f'workspace_dir: {in_repo["dir"]}\n'
                            + (f'deploy_check_override: {in_repo["override"]}\n' if in_repo['override'] else ''))
        text = text.replace('push_after_milestone: false', 'push_after_milestone: true')
    if repos:
        blocks = []
        for r in repos:
            blocks.append('\n'.join([
                f'  - id: {r["id"]}',
                f'    path: {r["path"]}',
                f'    base: {r["base"]}',
                f'    branch_prefix: {r["branch_prefix"] or base["PROGRAM"] + "/"}',
                '    worktree_root: .claude/worktrees',
                '    worktree_setup: []',
                '    merge_policy: sequential',
                '    shared_paths: []',
                '    resources: []',
                '    checks: []',
            ]))
        text = text.replace('repos: []\n', 'repos:\n' + '\n'.join(blocks) + '\n')
    blocks = []
    if modules:
        for m in modules:
            blocks.append('\n'.join([
                f'  - id: {m["id"]}',
                f'    repo: {m["repo"]}',
                f'    base: {m["base"]}',
                f'    session: {m["session"]}',
                '    tests: []',
            ]))
    for a in areas:
        blocks.append('\n'.join([
            f'  - id: {a["id"]}',
            f'    kind: {a["kind"]}',
            f'    repo: {a["repo"]}',
            f'    paths: {yaml_list(a["paths"])}',
            f'    session: {a["session"]}',
        ]))
    if blocks:
        text = text.replace('modules: []\n', 'modules:\n' + '\n'.join(blocks) + '\n')
    return text


def cmd_new_wp(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('new-wp')
    mod = args.module.lower()
    modules = ws.modules()
    if mod not in modules:
        known = ', '.join(sorted(modules)) or 'none'
        raise OrchError(f'unknown module {mod!r} (orch.yaml modules: {known})')
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]*', args.slug):
        raise OrchError(f'slug {args.slug!r} must match [a-z0-9][a-z0-9-]* (lowercase words joined by hyphens, '
                        'for example: orders-list); the title goes to --title "..."')
    module = modules[mod]
    prefix = f'WP-{mod.upper()}-'
    _, _, rows = ws.table(ws.status, 'wp')
    numbers = [int(m.group(1)) for p in ws.wp_dir.glob(prefix + '*.md')
               if (m := re.match(re.escape(prefix) + r'(\d+)', p.name))]
    numbers += [int(m.group(1)) for r in rows
                if (m := re.fullmatch(re.escape(prefix) + r'(\d+)', plain_id(r['wp'])))]
    number = runtime_commands.allocate(ws, prefix.rstrip('-'), max(numbers, default=0) + 1,
                                       getattr(args, 'request_id', None))
    wp = f'{prefix}{number:02d}'
    path = ws.wp_dir / f'{wp}-{args.slug}.md'
    title = args.title or args.slug.replace('-', ' ')
    if getattr(args, 'request_id', None):
        existing = ws.wp_rows().get(wp)
        if existing:
            if ws.wp_path(existing['wp']) != path or existing['title'] != title:
                raise OrchError('request-id already created a WP with different slug or title')
            print(f'{wp} {path} (already created)')
            return 0
        if any(ws.wp_dir.glob(wp + '-*.md')):
            raise OrchError('reserved WP has a different or orphaned file; reconcile it before retry')
    _, stream_modules, _ = ws.streams()
    sm = stream_modules[mod]
    session = sm.session
    mapping = {'WP': wp, 'WP_TITLE': title, 'MODULE': mod, 'REPO': sm.repo.path,
               'BASE': sm.repo.base, 'SESSION': session,
               'TAG': ws.tag, 'WP_PATH': str(path.resolve()), 'DATE': today(),
               'COORDINATOR': ws.coordinator}
    workspace = {'mode': 'in-repo' if ws.in_repo else 'separate', 'branch': ws.workspace_branch,
                 'wp_rel': os.path.relpath(path.resolve(), ws.git_top) if ws.in_repo else None}
    mapping.update(streams.wp_fields(ws.lang, sm, wp, args.slug, str(path.resolve()), ws.tag,
                                     ws.coordinator, workspace, streams.active_models(ws.config)))
    if ws.config.get('client') == 'codex':
        mapping.update(codex_adapter.fields(ws.lang, sm, wp, args.slug, str(path.resolve()), ws.tag,
                                            ws.coordinator, streams.active_models(ws.config), ws.config.get('shell')))
    else:
        prompt = mapping['START_PROMPT']
        mapping['START_PROMPT'] += '\n\n' + project_instructions.GUIDANCE
        mapping['START_COMMAND'] = mapping['START_COMMAND'].replace(prompt, mapping['START_PROMPT'])
    template = ws.wp_dir / '_TEMPLATE.md'
    text = template.read_text(encoding='utf-8')
    for old in OLD_SETTINGS_NOTES:  # templates before 0.6.0 contradict the start command dispatch prints
        text = text.replace(old, '{{START_NOTE}}')
    safe_edit.create(path, fill(text, mapping))
    link = f'[{wp}](work-packages/{path.name})'
    line = row([link, mod, title, 'DRAFT', session, '—', today()])
    ws.rewrite_table(ws.status, 'wp', lambda body: body + [line])
    ws.journal(f'{wp} created (DRAFT)', wp=wp, evidence=f'work-packages/{path.name}')
    print(f'{wp} {path}')
    return 0


OLD_SETTINGS_NOTES = (
    'No `--settings` in this version: settings files are generated only in a later version.',
    'Без `--settings` в этой версии: файлы настроек появятся только в следующей версии.',
)


def escalation_restart(ws, module, wp):
    """(model, how): the restart of a module session on the escalation model. A local restart repeats the
    flags of the dispatch command (name, permission mode, settings, worktree) and changes only the model (#66)."""
    if ws.config.get('client') == 'codex':
        models = streams.active_models(ws.config) or {}
        target = models.get('escalate')
        return target or 'owner-selected Codex model', (
            f'owner restarts the stopped registered Codex session with --model {target}' if target
            else 'owner selects a Codex model; no automatic Claude model mapping')
    models = ws.config.get('models') if isinstance(ws.config.get('models'), dict) else {}
    target = str(models.get('escalate') or 'opus')
    target_effort = models.get('escalate_effort')
    if module.cloud:
        return target, (f'in the same cloud session choose {target} in the model list (or send `/model {target}`'
                        + (f' and `/effort {target_effort}`' if target_effort else '') + ')')
    branch = wp_context(ws, wp)[2].get('branch')
    trees = [e for e in streams.worktrees(module.repo) if branch and e.get('branch') == branch
             and streams.is_linked_worktree(e['path'])] if module.repo.local.is_dir() else []
    where = (module.repo.path if not trees and re.fullmatch(r'~[\w./-]*', module.repo.path) else
             shlex_quote(session_settings.command_path(trees[0]['path'] if trees else module.repo.local)))
    command = streams.apply_model_flags(f'cd {where} && claude --resume {module.session} --name {module.session}',
                                        target, target_effort)
    settings = session_settings.settings_path(ws.root, module.id)
    if settings.is_file():
        command = session_settings.apply_flags(command, settings.resolve(), ws.config.get('permission_mode'))
    elif ws.config.get('permission_mode'):
        command = command.replace(' --model ', f' --permission-mode {ws.config["permission_mode"]} --model ', 1)
    return target, session_settings.shell_command(command, ws.config.get('shell'))


def review_round(ws, wp):
    """(rounds used in this cycle, report) of the latest review round of wp (orchestration/reviews.json)."""
    entry = review_policy.entry_of(ws, wp)
    if not entry['rounds']:
        return 0, None
    return review_policy.position(entry, review_policy.policy(ws.config))[0], Path(entry['rounds'][-1]['report']).name


def escalate_on_revise(ws, wp):
    """REVISE before the last rework (at most round 3): a revision count is evidence, repeated identical
    findings are not inferred."""
    import autonomy
    number, report = review_round(ws, wp)
    if not report or number < max(1, review_policy.escalation_round(review_policy.policy(ws.config))) or (autonomy.local_roles(ws) and ws.config.get('continuation') == 'auto'):
        return
    try:
        _, module, _ = wp_context(ws, wp)
    except OrchError:
        return
    if any(item['text'].startswith(f'{wp}: round ') and 'restart the module session' in item['text']
           for item in open_owner_items(ws)):
        return
    target, how = escalation_restart(ws, module, wp)
    cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='R', where=f'reports/{report}',
                                 quiet=True, text=f'{wp}: round {number}: another revision round - '
                                                  f'restart the module session on {target}: {how} ; expected: the '
                                                  'session continues on the stronger model with its context'))
    print(f'escalation: {wp} REVISE at round {number}: owner item to restart the session on {target}', file=sys.stderr)


PR_NUMBER = re.compile(r'^#?(\d+)$')


def forge_host(host):
    """True for a host a pull request URL can live on: not loopback, private, link-local or dotless."""
    import ipaddress
    host = (host or '').split(':')[0].lower()
    if not host or host == 'localhost' or '.' not in host:
        return False
    try:
        address = ipaddress.ip_address(host)
    except ValueError:
        return True
    return not (address.is_loopback or address.is_private or address.is_link_local)


def pr_from_number(repo, number):
    """The PR URL of number in the repository's hosted origin (owner/name from origin_name), or None when
    the origin is not a forge (for example the loopback git proxy of a cloud session)."""
    origin = streams.normalized_origin(repo.local) if repo.local.is_dir() else None
    name = streams.origin_name(repo)
    if not origin or origin.startswith('/') or not name or not forge_host(origin.split('/')[0]):
        return None
    return f'https://{origin.split("/")[0]}/{name}/pull/{number}'


def pr_cell(ws, wp, value):
    """The normalized PR cell: a pull request URL (a number is expanded by origin), optionally followed by
    the accepted-revision note; '—' clears it. Anything else is refused."""
    value = ' '.join(value.split())
    if value in ('—', '-', ''):
        return '—'
    match = re.fullmatch(r'(\S+)?\s*(\(accepted [0-9a-f]{7,40}\))?', value)
    head, note = (match.group(1), match.group(2)) if match else (value, None)
    if head is None and note:
        return note
    url = re.match(r'https?://\S+?/pull/\d+', head or '')  # .../pull/87/files, ?w=1, #issuecomment-1
    if url:
        return url.group(0) + (f' {note}' if note else '')
    number = PR_NUMBER.match(head or '')
    if number:
        _, module, _ = wp_context(ws, wp)
        url = pr_from_number(module.repo, number.group(1))
        if not url:
            raise OrchError(f'{wp}: #{number.group(1)} cannot be expanded: repository {module.repo.id} has no hosted '
                            'origin; record the full URL, for example https://github.com/<owner>/<repo>/pull/87')
        return url + (f' {note}' if note else '')
    raise OrchError(f'{wp}: the PR cell takes a pull request URL or number, for example '
                    'https://github.com/<owner>/<repo>/pull/87 or #87; got ' + repr(value))


def cmd_set(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('set')
    column = args.column.lower()
    if column not in SETTABLE:
        raise OrchError(f'column must be one of: {", ".join(SETTABLE)}')
    value = ' '.join(args.text.split())
    if column == 'pr':
        value = pr_cell(ws, args.wp, value)
        guard_new_delivery(ws, args.wp, value)
    if column == 'status' and not valid_status(value):
        raise OrchError(f'invalid status {value!r}; allowed: {", ".join(STATUSES)}, '
                        'BLOCKED (reason), CANCELLED (reason), HOLD (reason)')
    if column == 'status' and value in ('ACCEPTED', 'DONE'):
        _, _, meta = wp_context(ws, args.wp)
        if meta.get('execution') == 'research':
            import autonomy
            record = autonomy.registry(ws)[1].get('research', {}).get(args.wp)
            # A partial result is accepted for what it resolved; its remainder belongs to another WP.
            if not record or record['phase'] not in ('accepted', 'partial'):
                raise OrchError('research acceptance requires an accepted or partial verdict for every frozen criterion')
    columns = TABLES['wp'][1]
    _has_wp(ws, args.wp)
    if column == 'status':
        research_wp = (streams.wp_meta(wp_file(ws, args.wp), None).get('execution') == 'research'
                       if wp_file(ws, args.wp) and wp_file(ws, args.wp).is_file() else False)
        review_policy.status_changed(ws, args.wp, ws.wp_rows()[args.wp]['status'], value,
                                     getattr(args, 'internal', False), research_wp)
    found = {}

    def transform(body):
        result = []
        for line in body:
            cells = split_row(line)
            if cells and plain_id(cells[0]) == args.wp:
                found['old'] = cells[columns.index(column)]
                cells[columns.index(column)] = cell(value)
                cells[columns.index('updated')] = today()
                line = '| ' + ' | '.join(cells) + ' |'
            result.append(line)
        return result

    ws.rewrite_table(ws.status, 'wp', transform)
    if column == 'status':
        ws.journal(f'{args.wp}: {found["old"]} -> {value}', wp=args.wp,
                   evidence=args.evidence or '—')
        if value in ('REVIEW', 'DONE') or value.startswith('CANCELLED'):
            release_on_demand(ws, args.wp)
        if value in ('MERGED', 'VERIFIED_TEST', 'PROD', 'DONE') or value.startswith('CANCELLED'):
            clear_waits(ws, args.wp)
        if value == 'REVISE':
            escalate_on_revise(ws, args.wp)
        if value in ('DISPATCHING', 'IN_PROGRESS'):
            criteria_snapshot(ws, args.wp)
    if not getattr(args, 'quiet', False):
        print(f'{args.wp} {column} = {value}')
    return 0


def release_on_demand(ws, wp):
    """READY (status REVIEW) or the end of a package gives back its on-demand locks."""
    if not ws.has_table(ws.status, 'locks'):
        return
    repos = repos_by_id(ws)
    for lock in locks(ws):
        repo = repos.get(lock['repo'])
        name = lock['lock'].split(':', 1)[-1]
        if lock['holder'] != wp or repo is None or not repo.on_demand(name):
            continue
        if repo.on_demand_path(name) and ws.wp_rows()[wp]['status'] == 'REVIEW':
            continue  # review-start records the checked revision before releasing a path
        waiting = release(ws, lock['lock'], wp)
        ws.journal(f'on-demand lock {lock["lock"]} released at READY' +
                   (f'; next in queue: {", ".join(waiting)}' if waiting else ''), wp=wp, evidence='orch.py set')
        print(f'lock {lock["lock"]}: released' + (f'; next in queue: {", ".join(waiting)}' if waiting else ''),
              file=sys.stderr)


def _has_wp(ws, wp):
    _, _, rows = ws.table(ws.status, 'wp')
    count = sum(1 for r in rows if plain_id(r['wp']) == wp)
    if count != 1:
        raise OrchError(f'{wp}: expected exactly one row in the WP table, found {count}')
    return True


def cmd_model(args):
    """Set the implementer model, effort and reason of a package (header rows and start command)."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('model')
    model, effort = args.model, args.effort
    errors = streams.model_errors('model', model, effort, ws.config.get('client', 'claude'))
    if errors:
        raise OrchError('; '.join(errors))
    r, module, _ = wp_context(ws, args.wp)
    path = ws.wp_path(r['wp'])
    text = path.read_text(encoding='utf-8')
    header = streams.wp_header(text)
    labels = {key: next((l for l in streams.WP_LABELS[key] if l in header), None)
              for key in ('model', 'effort', 'model_reason')}
    if not all(labels.values()):
        raise OrchError(f'{args.wp}: the package has no Model/Effort/Model reason rows (created before 0.5.0); '
                        'add them by point edit first')
    values = {'model': f'`{model}`', 'effort': f'`{effort}`' if effort else '—', 'model_reason': cell(args.reason)}
    pairs = []
    for key, label in labels.items():
        line = next(l for l in text.split('\n') if l.startswith(f'| {label} |'))
        pairs.append((line, f'| {label} | {values[key]} |'))
    commands = [b for b in re.findall(r'```bash\n(.*?)\n\s*```', text, re.S)
                if b.strip().startswith('cd ') and ' claude ' in b]
    if commands and not module.cloud:
        pairs.append((commands[-1], streams.apply_model_flags(commands[-1], model, effort)))
    safe_edit.replace_many(path, [(o, n) for o, n in pairs if o != n])
    ws.journal(f'{args.wp}: model {model}' + (f', effort {effort}' if effort else '') + f' ({args.reason})',
               wp=args.wp, evidence='orch.py model')
    print(f'{args.wp}: model {model}' + (f', effort {effort}' if effort else ''))
    return 0


def cmd_cloud_env(args):
    """Record the owner's cloud environment name (program level, or one module)."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('cloud-env')
    config = ws.root / 'orch.yaml'
    text = config.read_text(encoding='utf-8')
    value = json.dumps(args.name, ensure_ascii=False)
    if args.module:
        match = re.search(r'(?m)^  - id: ' + re.escape(args.module) + r'\n((?:    .*\n)*)', text)
        if not match:
            raise OrchError(f'module {args.module} not found in orch.yaml')
        block = match.group(0)
        current = re.search(r'(?m)^    cloud_environment: .*\n', block)
        new_block = (block.replace(current.group(0), f'    cloud_environment: {value}\n') if current
                     else block + f'    cloud_environment: {value}\n')
        safe_edit.replace_once(config, block, new_block)
    else:
        current = re.search(r'(?m)^cloud_environment: .*$', text)
        if current:
            safe_edit.replace_once(config, current.group(0) + '\n', f'cloud_environment: {value}\n')
        else:
            line = re.search(r'(?m)^sessions: .*$', text) or re.search(r'(?m)^program: .*$', text)
            safe_edit.replace_once(config, line.group(0) + '\n', f'{line.group(0)}\ncloud_environment: {value}\n')
    ws.journal(f'cloud environment {args.name}' + (f' for module {args.module}' if args.module else ''),
               evidence='owner answer; orch.py cloud-env')
    print(f'cloud environment: {args.name}')
    return 0


def cmd_journal(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.journal(args.event, wp=args.wp or '—', evidence=args.evidence or '—')
    print('journal: ok')
    return 0


def next_id(ids, prefix, ws=None):
    numbers = [int(m.group(1)) for i in ids if (m := re.fullmatch(prefix + r'-(\d+)', i))]
    number = runtime_commands.allocate(ws, prefix, max(numbers, default=0) + 1) if ws else max(numbers, default=0) + 1
    return f'{prefix}-{number}'


def cmd_owner(args):
    ws = Workspace(find_workspace(args.workspace))
    _, _, rows = ws.table(ws.status, 'owner')
    if args.action == 'add':
        if not getattr(args, 'allow_closed', False):
            ws.require_open('owner add')
        kind = args.target.upper()
        if kind not in ('R', 'P'):
            raise OrchError('owner add takes R (action) or P (question)')
        new = next_id([plain_id(r['id']) for r in rows], kind, ws)
        cells = [new, cell(args.text), cell(args.where or '—'), today(), '']
        line = '| ' + ' | '.join(cells) + ' |'
        ws.rewrite_table(ws.status, 'owner', lambda body: body + [line])
        ws.journal(f'{new} opened for owner', evidence=args.where or '—')
        if not getattr(args, 'quiet', False):
            print(new)
        return 0
    target = args.target.upper()
    matches = [r for r in rows if plain_id(r['id']) == target]
    if len(matches) != 1:
        raise OrchError(f'{target}: expected exactly one owner row, found {len(matches)}')
    if matches[0]['closed']:
        raise OrchError(f'{target} is already closed: {matches[0]["closed"]}')
    if args.action == 'carry':
        carry_to_backlog(ws, target, matches[0], args.text)
    note = {'close': f'{today()}: {args.text}', 'drop': f'{today()} dropped: {args.text}',
            'carry': f'{today()} carried to backlog.md: {args.text}'}[args.action]

    def transform(body):
        result = []
        for line in body:
            cells = split_row(line)
            if cells and plain_id(cells[0]) == target:
                line = '| ' + ' | '.join([f'~~{target}~~', f'~~{cells[1]}~~', cells[2], cells[3],
                                          cell(note)]) + ' |'
            result.append(line)
        return result

    ws.rewrite_table(ws.status, 'owner', transform)
    verb = {'close': 'closed', 'drop': 'dropped', 'carry': 'carried to backlog'}[args.action]
    ws.journal(f'{target} {verb}', evidence=args.text)
    print(f'{target} {verb}')
    return 0


def carry_to_backlog(ws, item_id, item, reason):
    """Append an open owner item to backlog.md (created from the template on first use)."""
    return add_backlog(ws, item['text'], item_id, reason)


def add_backlog(ws, text, origin, reason):
    path = ws.root / 'backlog.md'
    if not path.is_file():
        template = (TEMPLATES / ws.lang / 'backlog.md').read_text(encoding='utf-8')
        safe_edit.create(path, fill(template, {'PROGRAM_TITLE': ws.config.get('title') or ws.config.get('program')}))
    _, _, rows = ws.table(path, 'backlog')
    new = next_id([plain_id(r['id']) for r in rows], 'B', ws)
    line = row([new, today(), text, origin, reason])
    ws.rewrite_table(path, 'backlog', lambda body: body + [line])
    return new


NONE_ITEMS = ('none', 'нет', '—', '-', 'n/a')


def backlog_candidates(ws):
    """(origin, item) collected at close (0.22.0): non-blockers of review reports, assumptions marked for a
    revisit, open owner revision items; without those already in backlog.md."""
    path = ws.root / 'backlog.md'
    known = {r['item'] for r in ws.table(path, 'backlog')[2]} if path.is_file() else set()
    found = []
    for report in sorted((ws.root / 'reports').glob('*.md')) if (ws.root / 'reports').is_dir() else []:
        if not re.search(r'-(review|acceptance)-\d{8}', report.name) and not report.name.endswith('-review.md'):
            continue
        text = report.read_text(encoding='utf-8')
        body = report_section(text, '## Non-blockers (backlog)') or report_section(text, '## Не блокеры (backlog)')
        if not body or unfilled(body):
            continue
        for line in body.splitlines():
            item = re.sub(r'^\s*(\d+[.)]|[-*])\s*', '', line).strip()
            if item and item.lower().strip('.') not in NONE_ITEMS:
                found.append((f'reports/{report.name}', item))
    for r in ws.table(ws.decisions, 'decisions')[2]:
        if plain_id(r['id']).startswith('A-') and re.search(r'revisit|review later|пересмотр', r['text'], re.I):
            found.append((plain_id(r['id']), r['text']))
    revisions = ws.root / 'revisions.md'
    if revisions.is_file():
        for r in ws.table(revisions, 'revisions')[2]:
            if r['status'] not in ('done', 'rejected'):
                found.append((plain_id(r['id']), r['item']))
    for r in review_policy.backlog_rows(ws):
        if r['status'] in review_policy.OPEN_ROWS:
            found.append((plain_id(r['id']), f'[{r["severity"]}/{r["likelihood"]}, {r["source"]}] {r["finding"]}'))
    seen, unique = set(known), []
    for origin, item in found:
        text = ' '.join(item.split())
        if text not in seen:
            seen.add(text)
            unique.append((origin, text))
    return unique


REVISION_STATUSES = ('open', 'in-progress', 'done', 'rejected')


def cmd_revisions(args):
    """Owner revision documents (0.22.0): import their items into revisions.md, link them to packages and
    statuses, print the status summary for the owner after a rollout."""
    ws = Workspace(find_workspace(args.workspace))
    path = ws.root / 'revisions.md'
    if args.action != 'summary':
        ws.require_open('revisions')
        if not path.is_file():
            template = (TEMPLATES / ws.lang / 'revisions.md').read_text(encoding='utf-8')
            safe_edit.create(path, fill(template, {'PROGRAM_TITLE': ws.config.get('title') or ws.config.get('program')}))
    rows = ws.table(path, 'revisions')[2] if path.is_file() else []
    if args.action == 'import':
        source = Path(args.target or '')
        if not source.is_file():
            raise OrchError('revisions import takes the owner\'s document: a file with numbered or bulleted items')
        items = []
        for line in source.read_text(encoding='utf-8').splitlines():
            found = re.match(r'^\s*(?:\d+[.)]|[-*])\s+(.+)$', line)
            if found:
                screen = re.match(r'\[([^\]]+)\]\s*(.*)', found.group(1).strip())
                items.append((screen.group(2), screen.group(1)) if screen else (found.group(1).strip(), '—'))
        if not items:
            raise OrchError(f'{source}: no numbered or bulleted items')
        ids, lines = [plain_id(r['id']) for r in rows], []
        for text, screen in items:
            new = next_id(ids, 'V', ws)
            ids.append(new)
            lines.append(row([new, text, screen, '—', '—', 'open', args.source or source.name]))
        ws.rewrite_table(path, 'revisions', lambda body: body + lines)
        ws.journal(f'{len(lines)} owner revision items imported ({ids[-len(lines)]}..{ids[-1]})',
                   evidence=args.source or source.name)
        print(f'revisions: {len(lines)} items imported into revisions.md')
        return 0
    if args.action == 'set':
        target = (args.target or '').upper()
        if target not in [plain_id(r['id']) for r in rows]:
            raise OrchError(f'{args.target}: no such revision item (V-n)')
        if args.status and args.status not in REVISION_STATUSES:
            raise OrchError(f'--status takes {", ".join(REVISION_STATUSES)}')
        if args.wp and args.wp not in ws.wp_rows():
            raise OrchError(f'{args.wp}: no such package')
        if not (args.status or args.wp or args.cls):
            raise OrchError('revisions set V-n takes --status, --wp or --class')
        columns = TABLES['revisions'][1]

        def transform(body):
            result = []
            for line in body:
                cells = split_row(line)
                if cells and plain_id(cells[0]) == target:
                    for key, value in (('status', args.status), ('wp', args.wp), ('class', args.cls)):
                        if value:
                            cells[columns.index(key)] = cell(value)
                    line = '| ' + ' | '.join(cells) + ' |'
                result.append(line)
            return result
        ws.rewrite_table(path, 'revisions', transform)
        ws.journal(f'{target}: ' + ', '.join(f'{k} {v}' for k, v in (('status', args.status), ('wp', args.wp),
                                                                     ('class', args.cls)) if v), evidence='orch.py revisions set')
        print(f'{target} updated')
        return 0
    counts = {s: sum(1 for r in rows if r['status'] == s) for s in REVISION_STATUSES}
    if args.json:
        print(json.dumps({'total': len(rows), 'by_status': counts, 'items': rows}, ensure_ascii=False, indent=2))
        return 0
    print(f'Owner revisions: {len(rows)} items; ' + ', '.join(f'{s} {n}' for s, n in counts.items()))
    print('\n| ID | Item | Screen | WP | Status |\n|---|---|---|---|---|')
    for r in rows:
        print(f'| {plain_id(r["id"])} | {r["item"]} | {r["screen"]} | {r["wp"]} | {r["status"]} |')
    return 0


def open_owner_items(ws):
    _, _, rows = ws.table(ws.status, 'owner')
    return [r for r in rows if not r['closed'] and not r['id'].startswith('~~')]


def cmd_queue(args):
    ws = Workspace(find_workspace(args.workspace))
    items = open_owner_items(ws)
    if args.json:
        print(json.dumps(items, ensure_ascii=False, indent=2))
        return 0
    if not items:
        print('owner queue: empty')
    for item in items:
        print(f'{item["id"]} | {item["text"]} | {item["where"]} | {item["opened"]}')
    return 0


def cmd_decide(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('decide')
    kind = args.kind.upper()
    if kind not in ('D', 'A', 'Q'):
        raise OrchError('decide takes D (decision), A (assumption) or Q (question)')
    if bool(args.text) == bool(getattr(args, 'file', None)):
        raise OrchError('decide takes the text or --file <path>, one of them')
    if args.file:  # 0.22.0: long decisions without shell quoting; one table cell
        source_file = Path(args.file)
        if not source_file.is_file():
            raise OrchError(f'{args.file}: no such file')
        args.text = ' '.join(source_file.read_text(encoding='utf-8').split())
        if not args.text:
            raise OrchError(f'{args.file} is empty')
    question = (getattr(args, 'question', None) or '').upper()
    questions = ws.root / 'customer-questions.md'
    if question:  # 0.22.0: the customer's answer closes the question with this decision
        if kind != 'D':
            raise OrchError('--question takes a decision: decide D "<answer>" --question CQ-n')
        rows_q = ws.table(questions, 'customer_questions')[2] if questions.is_file() else []
        match = [r for r in rows_q if plain_id(r['id']) == question]
        if len(match) != 1:
            raise OrchError(f'{question}: no such question in customer-questions.md')
        if match[0]['decision'] not in ('', '—', '-') and not match[0]['decision'].startswith('<'):
            raise OrchError(f'{question} is already answered by {match[0]["decision"]}')
    if args.closes:
        target = args.closes.upper()
        owner_rows = [r for r in open_owner_items(ws) if r['id'] == target]
        if len(owner_rows) != 1:
            raise OrchError(f'{target}: not an open owner item')
    _, _, rows = ws.table(ws.decisions, 'decisions')
    new = next_id([plain_id(r['id']) for r in rows], kind, ws)
    source = args.source or (args.closes and f'answer to {args.closes.upper()}') or \
        (question and f'customer answer {question}') or '—'
    line = row([new, today(), args.text, source])
    ws.rewrite_table(ws.decisions, 'decisions', lambda body: body + [line])
    if question:
        columns = TABLES['customer_questions'][1]

        def answered(body):
            result = []
            for text_line in body:
                cells = split_row(text_line)
                if cells and plain_id(cells[0]) == question:
                    cells[columns.index('answer')] = cell(args.text)
                    cells[columns.index('decision')] = new
                    text_line = '| ' + ' | '.join(cells) + ' |'
                result.append(text_line)
            return result
        ws.rewrite_table(questions, 'customer_questions', answered)
    ws.journal(f'{new} recorded', evidence=source)
    if args.closes:
        cmd_owner(argparse.Namespace(workspace=str(ws.root), action='close', target=target,
                                     text=f'answered by {new}'))
    print(new)
    return 0


# ---------------------------------------------------------------- lint

def lint(ws):
    errors = []
    config = ws.config
    for key in ('program', 'tag', 'owner_language'):
        if not config.get(key):
            errors.append(f'orch.yaml: missing {key}')
    if config.get('owner_language') not in (None, *LANGUAGES):
        errors.append(f'orch.yaml: owner_language must be one of {LANGUAGES}')
    if config.get('spec_graph', 'none') not in ('none', 'nacl'):
        errors.append('orch.yaml: spec_graph must be none or nacl')
    if config.get('permission_mode') is not None and \
            config.get('permission_mode') not in session_settings.PERMISSION_MODES:
        errors.append(f'orch.yaml: permission_mode must be one of {", ".join(session_settings.PERMISSION_MODES)}')
    raw_points = [config.get('checkpoints')] + [m.get('checkpoints') for m in config.get('modules') or []
                                               if isinstance(m, dict)]
    for points in raw_points:
        for point in streams.as_list(points):
            if point not in session_settings.CHECKPOINTS:
                errors.append(f'orch.yaml: checkpoint {point!r} must be one of '
                              f'{", ".join(session_settings.CHECKPOINTS)}')
    errors.extend(delivery.errors(config, decision_ids(ws)))
    errors.extend(review_policy.problems(ws))
    levels = delivery.settings(config)
    denied = [level for level in delivery.LEVELS if levels[level] == 'orchestrator' and
              setup_denies(ws, str(levels['enabled_by']), level)]
    if denied:
        errors.append(f'orch.yaml: delivery {", ".join(denied)}: orchestrator, but {levels["enabled_by"]} leaves it with the owner')
    if delivery.settings(config)['stand'] == 'orchestrator':
        for module in ws.streams()[1].values():
            try:
                delivery.stand_plan(module)
            except delivery.DeliveryError as error:
                if module_delivers(ws, module.id):
                    errors.append(f'{module.id}: {error}')
    if config.get('bug_reports') not in (None, 'confirm', 'auto'):
        errors.append('orch.yaml: bug_reports must be confirm or auto')
    if config.get('bug_reports') == 'auto':
        _, problem = report_policy(ws)
        if problem:
            errors.append(f'orch.yaml: {problem}')
    if config.get('shell') is not None and config.get('shell') not in session_settings.SHELLS:
        errors.append(f'orch.yaml: shell must be one of {", ".join(session_settings.SHELLS)}')
    vtimeout = config.get('verify_timeout')
    if vtimeout is not None and not (isinstance(vtimeout, int) and not isinstance(vtimeout, bool) and vtimeout > 0):
        errors.append('orch.yaml: verify_timeout must be a positive whole number of seconds')
    for kind, items in (('repo', config.get('repos') or []), ('module', config.get('modules') or [])):
        for item in items:
            if isinstance(item, dict):
                errors.extend(verification.pattern_errors(item, f'{kind} {item.get("id")}'))
    stale = config.get('lock_stale_hours')
    if stale is not None and not (isinstance(stale, int) and stale > 0):
        errors.append('orch.yaml: lock_stale_hours must be a positive whole number')
    ids = [str(m.get('id')) for m in config.get('modules') or [] if isinstance(m, dict)]
    for module in config.get('modules') or []:
        if not isinstance(module, dict) or not module.get('id') or not module.get('repo'):
            errors.append(f'orch.yaml: module needs id and repo: {module}')
    for dup in sorted({i for i in ids if ids.count(i) > 1}):
        errors.append(f'orch.yaml: duplicate module id {dup}')
    errors.extend(ws.streams()[2])

    tables = {}
    for path, name in ((ws.status, 'wp'), (ws.status, 'owner'), (ws.status, 'journal'),
                       (ws.decisions, 'decisions')):
        try:
            tables[name] = ws.table(path, name)[2]
        except (OrchError, FileNotFoundError) as error:
            errors.append(str(error))
    wp_rows = tables.get('wp', [])
    wp_ids = [plain_id(r['wp']) for r in wp_rows]
    for dup in sorted({i for i in wp_ids if wp_ids.count(i) > 1}):
        errors.append(f'status.md: duplicate WP {dup}')
    for r in wp_rows:
        if not valid_status(r['status']):
            errors.append(f'status.md: {plain_id(r["wp"])} has invalid status {r["status"]!r}')
        link = re.match(r'^\[[^\]]+\]\(([^)]+)\)$', r['wp'])
        if link and not (ws.root / link.group(1)).is_file():
            errors.append(f'status.md: {plain_id(r["wp"])} links to missing {link.group(1)}')
    files = sorted(p for p in ws.wp_dir.glob('WP-*.md')) if ws.wp_dir.is_dir() else []
    for path in files:
        meta = streams.wp_meta(path, None)
        errors.extend(f'work-packages/{path.name}: {e}'
                      for e in streams.model_errors('header', meta.get('model'), meta.get('effort'), ws.config.get('client', 'claude')))
    linked = ws.wp_files(wp_rows)
    if 'journal' in tables:
        errors.extend(review_policy.ledger_errors(ws))
    for path in files:
        if path.resolve() not in linked:
            errors.append(f'work-packages/{path.name}: no row in the status.md WP table')
    owner_ids = [plain_id(r['id']) for r in tables.get('owner', [])]
    for dup in sorted({i for i in owner_ids if owner_ids.count(i) > 1}):
        errors.append(f'status.md: duplicate owner item {dup}')
    for r in tables.get('owner', []):
        if not re.fullmatch(r'[RP]-\d+', plain_id(r['id'])):
            errors.append(f'status.md: owner item id must be R-n or P-n: {r["id"]}')
        if not re.fullmatch(r'\d{4}-\d{2}-\d{2}', r['opened']):
            errors.append(f'status.md: {plain_id(r["id"])} has no opened date')
        if r['id'].startswith('~~') and not re.match(r'\d{4}-\d{2}-\d{2}', r['closed']):
            errors.append(f'status.md: {plain_id(r["id"])} struck through without closing date')
    dates = [r['date'] for r in tables.get('journal', [])]
    for i, date in enumerate(dates):
        if not re.match(r'\d{4}-\d{2}-\d{2}', date):
            errors.append(f'status.md: journal line {i + 1} has no date')
    if dates != sorted(dates, reverse=True):
        errors.append('status.md: journal must be newest first')
    for name in ('locks', 'merge'):
        if ws.has_table(ws.status, name):
            try:
                tables[name] = ws.table(ws.status, name)[2]
            except OrchError as error:
                errors.append(str(error))
    backlog_path = ws.root / 'backlog.md'
    if backlog_path.is_file():
        try:
            backlog_ids = [plain_id(r['id']) for r in ws.table(backlog_path, 'backlog')[2]]
            for dup in sorted({i for i in backlog_ids if backlog_ids.count(i) > 1}):
                errors.append(f'backlog.md: duplicate {dup}')
        except OrchError as error:
            errors.append(str(error))
    lock_names = [r['lock'] for r in tables.get('locks', [])]
    for dup in sorted({n for n in lock_names if lock_names.count(n) > 1}):
        errors.append(f'status.md: lock {dup} appears twice')
    for r in tables.get('locks', []):
        if r['holder'] == FREE:
            if not waiting_of(r):
                errors.append(f'status.md: free lock {r["lock"]} without a queue should be removed')
        elif r['holder'] not in wp_ids:
            errors.append(f'status.md: lock {r["lock"]} held by unknown WP {r["holder"]}')
        if not re.fullmatch(r'[a-z0-9][a-z0-9-]*:.+', r['lock']):
            errors.append(f'status.md: lock name must be <repo>:<name>: {r["lock"]}')
    queued = [r['wp'] for r in tables.get('merge', []) if r['status'] == 'queued']
    for dup in sorted({w for w in queued if queued.count(w) > 1}):
        errors.append(f'status.md: {dup} queued for merge twice')
    for r in tables.get('merge', []):
        if r['wp'] not in wp_ids:
            errors.append(f'status.md: merge queue has unknown WP {r["wp"]}')
        if r['status'] not in ('queued', 'merged', 'dropped'):
            errors.append(f'status.md: merge queue status must be queued, merged or dropped: {r["status"]}')
        if not r['n'].isdigit():
            errors.append(f'status.md: merge queue position must be a number: {r["n"]}')
    if config.get('state', 'active') not in ('active', 'closed'):
        errors.append('orch.yaml: state must be active or closed')
    if config.get('state') == 'closed' and (ws.status).is_file():
        try:
            for r in ws.table(ws.status, 'wp')[2]:
                if not is_terminal(r['status']):
                    errors.append(f'status.md: program is closed but {plain_id(r["wp"])} is {r["status"]}')
        except OrchError:
            pass
    if config.get('workspace_mode', 'separate') not in ('separate', 'in-repo'):
        errors.append('orch.yaml: workspace_mode must be separate or in-repo')
    if ws.in_repo:
        if not ws.workspace_branch.startswith('orch/'):
            errors.append('orch.yaml: workspace_branch must start with orch/')
        rel = os.path.relpath(ws.root.resolve(), ws.git_top)
        if config.get('workspace_dir') and os.path.normpath(str(config['workspace_dir'])) != rel:
            errors.append(f'orch.yaml: workspace_dir {config["workspace_dir"]} does not match the workspace '
                          f'location {rel}')
    dec_ids = [plain_id(r['id']) for r in tables.get('decisions', [])]
    for dup in sorted({i for i in dec_ids if dec_ids.count(i) > 1}):
        errors.append(f'decisions.md: duplicate {dup}')
    errors.extend(criteria_errors(ws))

    for path in sorted(ws.root.rglob('*')):
        rel = path.relative_to(ws.root)
        if safe_edit.BACKUP_DIR_NAME in rel.parts or '.git' in rel.parts or not path.is_file():
            continue
        if not path.read_bytes().strip():
            errors.append(f'{rel}: empty file')
            continue
        try:
            text = path.read_text(encoding='utf-8')
        except UnicodeDecodeError:
            continue
        for pattern in SECRET_PATTERNS:
            if pattern.search(text):
                errors.append(f'{rel}: looks like a secret ({pattern.pattern[:24]}...)')
                break
        if safe_edit.MARKER_LINE.search(text):
            errors.append(f'{rel}: leftover edit marker line (<<<<<<< / ======= / >>>>>>>)')
        if path.name != '_TEMPLATE.md' and re.search(r'\{\{[A-Z_]+\}\}', text):
            errors.append(f'{rel}: unresolved template placeholder')
    return errors


def in_repo_deploy_problem(ws):
    """Why a state commit of an in-repo workspace could start a deploy, or None."""
    if not ws.in_repo or ws.config.get('deploy_check_override'):
        return None
    top, branch = ws.git_top, ws.workspace_branch
    base = next((m.repo.base for m in ws.streams()[1].values() if m.repo.key == str(top)), 'main')
    ref = next((r for r in (f'origin/{branch}', f'origin/{base}') if streams.ref_exists(top, r)), None)
    if ref is None:
        return f'neither origin/{branch} nor origin/{base} exists to judge the deploy by'
    candidates, _, refusals, any_dir = streams.deploy_safe_dirs(top, branch, ws.config.get('program', ''), ref)
    if refusals:
        return 'the deploy check cannot verify the workflows: ' + '; '.join(refusals)
    rel = os.path.relpath(ws.root.resolve(), top)
    if not streams.dir_is_safe(rel, candidates, any_dir):
        return f'{rel} is not under a directory every push workflow ignores (safe: {", ".join(candidates) or "none"})'
    return None


def session_client():
    """The client this command runs under, from its environment: codex, claude or None (unknown).
    Codex is checked first: a Codex session started from a Claude Code shell inherits CLAUDECODE."""
    forced = os.environ.get('ORCH_SESSION_CLIENT')
    if forced in ('claude', 'codex', 'none'):
        return None if forced == 'none' else forced
    if os.environ.get('CODEX_THREAD_ID') or os.environ.get('CODEX_SANDBOX'):
        return 'codex'
    if os.environ.get('CLAUDECODE'):
        return 'claude'
    return None


def client_check(ws):
    """{configured, session, match, command}: a coordinator of another client than orch.yaml names must switch
    the program first (one writer client at a time; delivery delegation is reset by the switch)."""
    configured = ws.config.get('client', 'claude')
    current = session_client()
    result = {'configured': configured, 'session': current, 'match': current in (None, configured)}
    if not result['match']:
        result['command'] = (f'orch.py client switch --target {current} --stopped-evidence "<every {configured} '
                             'writing session stopped>"')
    return result


def launched_models(ws):
    """{wp: model} of the latest recorded launch per package (orchestration/sessions.json), if any."""
    path = ws.root / 'orchestration' / 'sessions.json'
    try:
        data = json.loads(path.read_text(encoding='utf-8')) if path.is_file() else {}
    except (OSError, ValueError):
        return {}
    return {wp: run.get('model') for wp, run in (data.get('launches') or {}).items()
            if isinstance(run, dict) and run.get('model')}


def module_delivers(ws, module_id):
    """True when a package of the module waits for its stand: only then a missing stand transport is an error.
    Before that it is a warning, because the default settings hand the stand over before it is described."""
    return any(r['module'] == module_id and r['status'] in ('ACCEPTED', 'MERGED', 'DEPLOYED_TEST')
               for r in ws.wp_rows().values())


def lint_warnings(ws):
    """Non-blocking findings: 0.1.0 modules sharing a checkout, workspace in a module's main checkout."""
    warnings = list(ws.stream_warnings())
    _, modules, _ = ws.streams()
    if delivery.settings(ws.config)['stand'] == 'orchestrator':
        for module in modules.values():
            try:
                delivery.stand_plan(module)
            except delivery.DeliveryError as error:
                warnings.append(f'{module.id}: {error} before its first package is accepted')
    problem = in_repo_deploy_problem(ws)
    if problem:
        warnings.append(f'in-repo workspace: {problem}; commit refuses until the owner decides '
                        '(deploy_check_override: D-n)')
    if ws.wp_dir.is_dir():
        for path in sorted(ws.wp_dir.glob('WP-*.md')):
            meta = streams.wp_meta(path, None)
            if meta.get('effort') and not meta.get('model'):
                warnings.append(f'work-packages/{path.name}: Effort without Model has no effect on the start command')
        launched = launched_models(ws)
        graph = ws.config.get('spec_graph', 'none')
        ids = ws.wp_files(ws.wp_rows().values())  # A slug may start with a digit: the name alone is ambiguous.
        for path in sorted(ws.wp_dir.glob('WP-*.md')):
            meta = streams.wp_meta(path, None)
            wp_id = ids.get(path.resolve())
            if wp_id in launched and meta.get('model') and launched[wp_id] != meta.get('model'):
                warnings.append(f'work-packages/{path.name}: Model {meta["model"]} differs from the recorded launch '
                                f'({launched[wp_id]}): orch.py model {wp_id} {launched[wp_id]} --reason "<why>"')
            header = streams.wp_header(path.read_text(encoding='utf-8'))
            spec = (header.get('Specification', header.get('Спецификация', '')) or '').strip()
            if graph == 'none' and spec and not re.match(r'^(<|—|-|none|нет)', spec, re.I):
                warnings.append(f'work-packages/{path.name}: Specification is filled but spec_graph is none: '
                                'deliver gate G9 will require "graph: checked" in the review report')
        try:
            rows = ws.wp_rows()
        except OrchError:
            rows = {}
        for wp_id, row in rows.items():
            module = modules.get(row['module'].lower())
            path = ws.wp_path(row['wp'])
            if is_terminal(row['status']) or module is None or not module.repo.path_rules or not path or not path.is_file():
                continue
            paths = streams.wp_meta(path, module)['paths']
            for rule in module.repo.path_rules:
                if any(streams.patterns_overlap(rule['when'], p) for p in paths):
                    missing = [a for a in rule['add'] if not any(streams.patterns_overlap(a, p) for p in paths)]
                    if missing:
                        warnings.append(f'{wp_id}: paths cover {rule["when"]}, which usually also needs '
                                        f'{", ".join(missing)} (path_rules): orch.py scope add {wp_id} <path> '
                                        '--decision D-n, or the session will stop with a question')
    local = [m for m in modules.values() if not m.cloud]
    warning = streams.main_checkout_warning(ws.root, local)
    if warning:
        warnings.append(warning)
    if ws.config.get('client', 'claude') == 'claude' and not ws.config.get('permission_mode'):
        warnings.append('orch.yaml has no permission_mode (workspace before 0.6.0): ask the owner which permission '
                        'mode the sessions run in (auto recommended), add `permission_mode: <mode>` and run '
                        'orch.py settings all')
    warnings.extend(settings_warnings(ws))
    for lock in locks(ws):
        for waiting in waiting_of(lock):
            status = ws.wp_rows().get(waiting, {}).get('status', '')
            if status in ('MERGED', 'VERIFIED_TEST', 'PROD', 'DONE') or status.startswith('CANCELLED'):
                warnings.append(f'stale waiting request {waiting} for {lock["lock"]}: lock cancel')
    seen = set()
    for module in local:
        repo = module.repo
        if repo.key in seen:
            continue
        seen.add(repo.key)
        for command in session_settings.secret_copies(repo.worktree_setup):
            warnings.append(f'repo {repo.id}: worktree_setup `{command}` copies secrets or session settings into '
                            f'the worktree: {session_settings.WORKTREEINCLUDE_HINT}')
    template = ws.wp_dir / '_TEMPLATE.md'
    if template.is_file() and '{{IF_DENIED}}' not in template.read_text(encoding='utf-8'):
        warnings.append('work-packages/_TEMPLATE.md predates 0.6.0 (no section 6 "If a permission is denied"): new '
                        'packages lack it while dispatch starts sessions with --settings; copy section 6 and the '
                        f'Start command note from the plugin template templates/{ws.lang}/work-package.md by point '
                        'edit (new-wp already replaces the old "No --settings" note)')
    if ws.wp_dir.is_dir():
        rows = ws.wp_rows()
        for path, wp in sorted(ws.wp_files(rows.values()).items()):
            if not path.is_file():
                continue
            module = modules.get(rows[wp]['module'].lower())
            if module is None:
                continue
            _, unknown = lock_names(module.repo, streams.wp_meta(path, module))
            for name in unknown:
                warnings.append(f'work-packages/{path.name}: `{name}` in the Shared paths or Resources row is not '
                                f'a lock of repo {module.repo.id} (not in its shared_paths or resources); '
                                'dispatch ignores it')
    warnings.extend(stale_on_demand(ws))
    hold = delivery.settings(ws.config)['hold']
    if hold:
        warnings.insert(0, f'delivery is on hold: {hold} (orch.py unhold "<reason>" after the analysis)')
    check = client_check(ws)
    if not check['match']:
        warnings.insert(0, f'this session runs {check["session"]} but orch.yaml client is {check["configured"]}: '
                           f'do not coordinate from here; switch the program first: {check["command"]}')
    return warnings


def clock():
    """Now in UTC; ORCH_NOW ('YYYY-MM-DD HH:MMZ') replaces it for age checks in tests."""
    fixed = os.environ.get('ORCH_NOW')
    if fixed:
        return dt.datetime.strptime(fixed, '%Y-%m-%d %H:%MZ').replace(tzinfo=dt.timezone.utc)
    return dt.datetime.now(dt.timezone.utc)


def repos_by_id(ws):
    repos, modules, _ = ws.streams()
    found = {m.repo.id: m.repo for m in modules.values()}
    found.update(repos)
    return found


def stale_on_demand(ws):
    """On-demand locks held longer than lock_stale_hours (default 4): the session may have forgotten UNLOCK."""
    if not ws.has_table(ws.status, 'locks'):
        return []
    limit = ws.config.get('lock_stale_hours') or 4
    limit = limit if isinstance(limit, int) and limit > 0 else 4
    repos = repos_by_id(ws)
    out = []
    try:
        rows = locks(ws)
    except OrchError:
        return []
    for lock in rows:
        repo = repos.get(lock['repo'])
        name = lock['lock'].split(':', 1)[-1]
        if lock['holder'] == FREE or repo is None or not repo.on_demand(name):
            continue
        try:
            since = dt.datetime.strptime(lock['since'], '%Y-%m-%d %H:%MZ').replace(tzinfo=dt.timezone.utc)
        except ValueError:
            continue
        hours = (clock() - since).total_seconds() / 3600
        if hours >= limit:
            out.append(f'on-demand lock {lock["lock"]} held by {lock["holder"]} for {int(hours)} h (limit {limit} h): '
                       f'ask the session whether it still needs it; release with orch.py lock release {name} '
                       f'--wp {lock["holder"]} after its UNLOCK')
    return out


def cmd_lint(args):
    ws = Workspace(find_workspace(args.workspace))
    errors = lint(ws)
    for warning in lint_warnings(ws):
        print(f'lint: warning: {warning}', file=sys.stderr)
    for error in errors:
        print(f'lint: {error}', file=sys.stderr)
    if not errors:
        print(f'lint: clean ({ws.root})')
    return 1 if errors else 0


def git(root, *args, check=True):
    return subprocess.run(['git', '-C', str(root), *args], check=check, encoding='utf-8', errors='replace',
                          capture_output=True)


def commit_preconditions(ws):
    """Everything that must hold before a workspace commit; raises OrchError. Returns the branch."""
    if git(ws.root, 'rev-parse', '--is-inside-work-tree', check=False).returncode:
        raise OrchError(f'{ws.root} is not inside a git repository')
    branch = streams.current_branch(ws.root)
    if not branch or branch == 'HEAD':
        raise OrchError('detached HEAD: check out a branch first; nothing committed')
    repos, modules, _ = ws.streams()
    all_repos = list({m.repo.key: m.repo for m in modules.values()}.values()) + list(repos.values())
    conflict = streams.module_repo_conflict(ws.root, all_repos)
    if conflict:
        raise OrchError(conflict + '; nothing committed')
    if ws.in_repo:
        problem = in_repo_deploy_problem(ws)
        if problem:
            raise OrchError(f'in-repo workspace: {problem}; nothing committed. After an owner decision set '
                            'deploy_check_override: D-n in orch.yaml')
        if branch != ws.workspace_branch:
            raise OrchError(f'in-repo workspace: commits go only to {ws.workspace_branch}, the checkout is on '
                            f'{branch}; nothing committed')
    return branch


def push_branch(ws, root, branch):
    """Push the current branch to the same-named branch of its remote (never via an upstream that
    points elsewhere). A closed in-repo program whose branch is gone from origin (archived by the
    owner) is not pushed again. Returns False when the push failed."""
    remote = (ws.config.get('workspace_push_remote') or
              git(root, 'config', f'branch.{branch}.remote', check=False).stdout.strip() or 'origin')
    if ws.in_repo and ws.config.get('workspace_push_remote') and remote != 'origin':
        raise OrchError('in-repo workspace push must use the deploy-checked origin')
    if ws.closed and ws.in_repo:
        heads = git(root, 'ls-remote', '--heads', remote, branch, check=False)
        if heads.returncode == 0 and not heads.stdout.strip():
            print(f'note: {branch} is no longer on {remote} (archived): committed locally, not pushed')
            return True
    upstream = git(root, 'rev-parse', '--abbrev-ref', '@{u}', check=False)
    push = ['push', remote, f'HEAD:refs/heads/{branch}']
    if upstream.returncode:
        push.insert(1, '-u')
    elif upstream.stdout.strip() != f'{remote}/{branch}':
        print(f'note: upstream {upstream.stdout.strip()} left as is; pushed to {remote}/{branch}', file=sys.stderr)
    result = git(root, *push, check=False)
    if result.returncode:
        print(f'push failed: {result.stderr.strip()}', file=sys.stderr)
        return False
    print('push: ok')
    return True


def cmd_commit(args):
    ws = Workspace(find_workspace(args.workspace))
    errors = lint(ws)
    if errors:
        for error in errors:
            print(f'lint: {error}', file=sys.stderr)
        raise OrchError('lint failed; nothing committed')
    branch = commit_preconditions(ws)
    for warning in lint_warnings(ws):
        print(f'lint: warning: {warning}', file=sys.stderr)
    git(ws.root, 'add', '-A', '--', '.')
    if not git(ws.root, 'diff', '--cached', '--name-only', '--', '.').stdout.strip():
        print('commit: nothing to commit')
        return 0
    git(ws.root, 'commit', '-q', '-m', args.message, '--', '.')
    sha = git(ws.root, 'rev-parse', '--short', 'HEAD').stdout.strip()
    print(f'commit: {sha}')
    if ws.config.get('push_after_milestone') and not args.no_push:
        return 0 if push_branch(ws, ws.root, branch) else 1
    return 0


# ---------------------------------------------------------------- streams: locks, queue, dispatch

UPGRADE_SECTIONS = {
    'en': ('## Locks\n\nShared paths and resources of a repository; only the holder may change a shared\n'
           'path, push a migration, verify on the stand or run the dev stack on fixed ports. The\n'
           'holder releases after merge or verification. Waiting: packages queued for the lock.\n\n'
           '<!-- orch:locks -->\n| Lock | Repo | Holder | Since | Waiting | Note |\n'
           '|------|------|--------|-------|---------|------|\n\n'
           '## Merge queue\n\nWith `merge_policy: sequential`: one merge at a time; after each merge wait for\n'
           'the green stand deploy and health check, then rebase the next package.\n\n'
           '<!-- orch:merge -->\n| # | Repo | WP | PR | Rebase after | Status |\n'
           '|---|------|----|----|--------------|--------|\n\n'),
    'ru': ('## Замки\n\nОбщие пути и ресурсы репозитория; только держатель правит общий путь, пушит миграцию,\n'
           'проверяет на стенде, запускает dev-стек на фиксированных портах. Держатель отдаёт замок\n'
           'после merge или проверки. «Ждут» — пакеты в очереди на замок.\n\n'
           '<!-- orch:locks -->\n| Замок | Репозиторий | Держатель | С | Ждут | Примечание |\n'
           '|-------|-------------|-----------|---|------|------------|\n\n'
           '## Очередь слияний\n\nПри `merge_policy: sequential`: по одному; после каждого merge — зелёный деплой\n'
           'стенда и health-check, затем rebase следующего пакета.\n\n'
           '<!-- orch:merge -->\n| # | Репозиторий | WP | PR | Rebase после | Статус |\n'
           '|---|-------------|----|----|--------------|--------|\n\n'),
}


def require_table(ws, name):
    if not ws.has_table(ws.status, name):
        raise OrchError(f'status.md has no {TABLES[name][0]} table; run `orch.py upgrade` first')


def cmd_upgrade(args):
    ws = Workspace(find_workspace(args.workspace))
    if ws.has_table(ws.status, 'locks') and ws.has_table(ws.status, 'merge'):
        print('upgrade: status.md already has the locks and merge queue tables')
        return 0
    if ws.has_table(ws.status, 'locks') or ws.has_table(ws.status, 'merge'):
        raise OrchError('status.md has only one of the 0.2.0 tables; fix it by hand')
    text = ws.status.read_text(encoding='utf-8')
    marker = TABLES['journal'][0]
    head = text[:text.index(marker)]
    heading = head.rfind('\n## ')
    if heading < 0:
        raise OrchError('status.md: no heading before the journal table')
    anchor = text[heading + 1:text.index(marker) + len(marker)]
    safe_edit.replace_once(ws.status, anchor, UPGRADE_SECTIONS[ws.lang] + anchor)
    ws.journal('status.md upgraded: locks and merge queue tables', evidence='orch.py upgrade')
    print('upgrade: added locks and merge queue tables')
    return 0


def locks(ws):
    return ws.table(ws.status, 'locks')[2] if ws.has_table(ws.status, 'locks') else []


def wp_context(ws, wp):
    """(row, module, meta) of a work package, resolved against orch.yaml."""
    rows = ws.wp_rows()
    if wp not in rows:
        raise OrchError(f'{wp}: no row in the WP table')
    r = rows[wp]
    _, modules, _ = ws.streams()
    module = modules.get(r['module'].lower())
    if module is None:
        raise OrchError(f'{wp}: module {r["module"]} is not in orch.yaml')
    path = ws.wp_path(r['wp'])
    meta = streams.wp_meta(path, module) if path and path.is_file() else {
        'paths': module.paths, 'shared': [], 'resources': [], 'depends': [], 'branch': None}
    return r, module, meta


def lock_key(repo, name):
    return f'{repo.id}:{name}'


FREE = '—'


def resolve_commit(repo, value):
    if not re.fullmatch(r'[0-9a-fA-F]{7,40}', value or ''):
        raise OrchError('SHA must be a hexadecimal commit id (7-40 characters)')
    full = streams.git(repo.local, 'rev-parse', '--verify', '-q', f'{value}^{{commit}}').stdout.strip()
    if not re.fullmatch(r'[0-9a-f]{40}', full):
        raise OrchError(f'{value}: unknown or ambiguous commit; fetch the intended revision explicitly, then retry')
    return full


def cancel_wait(ws, key, wp):
    lock = next((r for r in locks(ws) if r['lock'] == key), None)
    if lock is None or wp not in waiting_of(lock):
        raise OrchError(f'{wp} has no waiting request for {key}; holder is never released by cancel')
    rest = [w for w in wait_entries(lock) if w.partition(' (')[0] != wp]
    update_lock(ws, key, {'waiting': ', '.join(rest) or FREE}, remove=lock['holder'] == FREE and not rest)
    ws.journal(f'{wp}: waiting request for {key} cancelled; holder preserved', wp=wp, evidence='orch.py lock cancel')
    print(f'{wp}: waiting request cancelled for {key}')


def clear_waits(ws, wp):
    for lock in locks(ws):
        if wp in waiting_of(lock):
            cancel_wait(ws, lock['lock'], wp)


def guard_new_delivery(ws, wp, candidate=None):
    """A correction may change status; another supply requires a new WP, never another merge row."""
    merged = [q for q in ws.table(ws.status, 'merge')[2] if q['wp'] == wp and q['status'] == 'merged'] if \
        ws.has_table(ws.status, 'merge') else []
    delivered = [q for q in ledger_rows(ws) if q['wp'] == wp]
    old = pr_url(ws.wp_rows().get(wp, {}).get('pr', ''))
    new = pr_url(candidate) if candidate else None
    if (merged or delivered) and (not new or old != new):
        raise OrchError(f'{wp} was already delivered: one WP = one PR/merge; create linked expand/contract WPs')


def finalize_verify(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('verify finalize')
    if not args.env or not args.sha or not args.report or not args.verdict or args.dry_run or args.list:
        raise OrchError('verify finalize WP requires --env --sha <full SHA> --report --verdict PASS|FAIL|WAIT')
    if not SHA40.fullmatch(args.sha):
        raise OrchError('verify finalize requires a full 40-character SHA')
    r, module, _ = wp_context(ws, args.wp)
    sha = resolve_commit(module.repo, args.sha)
    report = Path(args.report) if Path(args.report).is_absolute() else ws.root / args.report
    with state_io.transaction(ws.root):
        ws = Workspace(ws.root)
        r, module, _ = wp_context(ws, args.wp)
        try:
            data, text = acceptance.load(ws.root, report, args.wp, args.env, sha)
            if data['automatic'] != 'PASS' or not data['checks'] or any(x['verdict'] != 'PASS' for x in data['checks']):
                raise ValueError('automatic checks did not PASS')
            current = acceptance.criteria(ws.wp_path(r['wp']).read_text(encoding='utf-8'))
            if current != data['criteria']:
                raise ValueError('acceptance criteria changed; run verify again')
            if args.verdict in ('PASS', 'FAIL'):
                acceptance.validate_live(data, text, args.verdict, review_policy.deferred_criteria(ws, args.wp))
            final_path = Path(str(report) + '.final.json')
            final = {'wp': args.wp, 'env': args.env, 'sha': sha, 'verdict': args.verdict,
                     'report_digest': acceptance.digest(text)}
            runtime_commands.save(final_path, json.dumps(final, indent=2) + '\n')
        except (OSError, ValueError, KeyError) as error:
            raise OrchError(f'cannot finalize verification: {error}')
        target = verification.TARGET[args.env] if args.verdict == 'PASS' else 'VERIFYING'
        if args.verdict == 'PASS' and r['status'] in verification.LATER[args.env]:
            target = r['status']
        cmd_set(argparse.Namespace(workspace=str(ws.root), wp=args.wp, column='status', text=target, quiet=True,
                                   evidence=f'verify --env {args.env} {sha}: {workspace_rel(ws, report)}; live {args.verdict}'))
        ws.journal(f'{args.wp}: live acceptance {args.env} {args.verdict} at {sha}', wp=args.wp,
                   evidence=workspace_rel(ws, report))
        if args.verdict == 'FAIL':
            bug = write_bug(ws, args.wp, module, args.env, sha, workspace_rel(ws, report),
                            [{'kind': 'live', 'target': 'observed acceptance mismatch', 'exit': '—',
                              'output': ['See the failed live criterion and evidence in the report']}])
            delivery.set_key(ws.root / 'orch.yaml', 'hold', f'{args.wp}: live {args.env} acceptance failed ({bug})')
            ws.journal(f'{args.wp}: live failure; delivery held; send REVISE to module', wp=args.wp, evidence=bug)
        if args.env == 'test':
            ledger(ws, args.wp, pr_url(r['pr'], module.repo) or '—', sha, stand_verify=args.verdict)
        else:
            ledger_prod(ws, args.wp, pr_url(r['pr'], module.repo) or '—', prod_verify=args.verdict)
            for row_ in ledger_rows(ws, 'releases'):
                sheet = ws.root / 'release' / Path(row_['sheet']).name
                if row_['repo'] != module.repo.id or not sheet.is_file():
                    continue
                entries = [e for e in ws.table(sheet, 'release')[2] if e['repo'] == module.repo.id]
                if any(e['wp'] == args.wp for e in entries):
                    passed = all(acceptance.finalized(ws.root, e['wp'], 'prod', sha) for e in entries)
                    release_row(ws, row_['sheet'], module.repo.id, prod_verify='PASS' if passed else args.verdict
                                if args.verdict != 'PASS' else 'WAIT')
                    all_entries = ws.table(sheet, 'release')[2]
                    repo_rows = {x['repo']: x for x in ledger_rows(ws, 'releases') if x['sheet'] == row_['sheet']}
                    if passed and all(repo_rows.get(e['repo'], {}).get('prod_verify') == 'PASS' and
                                      ws.wp_rows().get(e['wp'], {}).get('status') in ('PROD', 'DONE') for e in all_entries):
                        owner_item(ws, f'FYI, no action needed: release {sheet.name}: all live PROD acceptances passed',
                                   workspace_rel(ws, sheet), dedup=f'FYI, no action needed: release {sheet.name}')
    print(f'{args.wp}: live {args.env} {args.verdict}; status {target}')
    return 0 if args.verdict == 'PASS' else 2 if args.verdict == 'WAIT' else 1


def wait_entries(lock):
    """The queue of a lock row: `WP`, or `WP (path)` with the requested path when it can differ from the row.
    ', ' separates entries only: queue_wp writes one inside a path as ',%20'."""
    return [w for w in lock['waiting'].split(', ') if w and w != FREE]


def waiting_of(lock):
    """Packages in the queue of a lock row, in order, each once."""
    return list(dict.fromkeys(w.partition(' (')[0] for w in wait_entries(lock)))


def lock_kind(repo, name):
    """'resource' or 'path'; anything else is refused (typos must not create new locks)."""
    if name in repo.resources:
        return 'resource'
    try:
        if any(streams.patterns_overlap(name, shared) for shared in repo.shared_paths):
            return 'path'
    except streams.StreamError as error:
        raise OrchError(str(error))
    import difflib
    close = difflib.get_close_matches(name, [*repo.resources, *repo.shared_paths], n=1)
    raise OrchError(f'unknown lock {name!r} in repo {repo.id}: not one of its resources '
                    f'({", ".join(repo.resources) or "none"}) and not within its shared_paths '
                    f'({", ".join(repo.shared_paths) or "none"})'
                    + (f'; did you mean {close[0]!r}?' if close else '')
                    + '. A new resource or shared path is added to the repository in orch.yaml first')


def lock_names(repo, meta):
    """(known, unknown) backticked names of the Shared paths and Resources rows: only names within the
    repository's shared_paths or resources are locks; other text is a lint warning, never a refusal."""
    known, unknown = [], []
    for name in meta['shared'] + meta['resources']:
        try:
            lock_kind(repo, name)
        except OrchError:
            unknown.append(name)
            continue
        known.append(name)
    return known, unknown


def dispatch_lock_names(module, meta):
    repo = module.repo
    known, _ = lock_names(repo, meta)
    names = [n for n in known if not repo.on_demand(n) and repo.resource_modes.get(n) != 'sequence']
    if module.cloud and repo.push_deploys and 'staging' in repo.resources and 'staging' not in names:
        names.append('staging')
    return names


def lock_collides(repo, lock, name):
    """True when a row of the lock table is the lock `name` or a path lock overlapping it."""
    kind = lock_kind(repo, name)
    other = lock['lock'].split(':', 1)[-1]
    other_kind = 'resource' if other in repo.resources else 'path'
    return kind == other_kind and (other == name or (kind == 'path' and streams.globs_intersect(other, name)))


def lock_conflicts(ws, repo, name, wp):
    """Locks of the same repository held by others that collide with name (paths by glob)."""
    lock_kind(repo, name)  # An unknown name is refused even while nothing is locked.
    return [lock for lock in locks(ws) if lock['repo'] == repo.id and lock['holder'] not in (wp, FREE)
            and lock_collides(repo, lock, name)]


def update_lock(ws, key, change=None, remove=False):
    def transform(body):
        out = []
        for line in body:
            cells = split_row(line)
            if cells and cells[0] == key:
                if remove:
                    continue
                values = dict(zip(TABLES['locks'][1], cells))
                values.update(change or {})
                line = '| ' + ' | '.join(cell(values[c]) if c in (change or {}) else values[c]
                                         for c in TABLES['locks'][1]) + ' |'
            out.append(line)
        return out
    ws.rewrite_table(ws.status, 'locks', transform)


def queued_path(name):
    return name.replace('%', '%25').replace(', ', ',%20')


def requested_path(text):
    return text.replace(',%20', ', ').replace('%25', '%')


def queue_wp(ws, lock, wp, name):
    """Queue wp for the lock `name` in the row that blocks it. The path is left out only when the row is that lock
    and no glob; a bare entry of a glob row comes from a version before 0.22.1, its path is unknown."""
    entry = wp if lock['lock'].split(':', 1)[-1] == name and not re.search(r'[*?{]', name) else f'{wp} ({queued_path(name)})'
    entries = wait_entries(next(r for r in locks(ws) if r['lock'] == lock['lock']))
    if entry not in entries:
        update_lock(ws, lock['lock'], {'waiting': ', '.join(entries + [entry])})


def leave_queues(ws, repo, wp, name):
    """wp got the lock `name`: drop the requests that it satisfies. Every other place in a queue stays (#65)."""
    for lock in locks(ws):
        if lock['repo'] != repo.id:
            continue
        row_name, entries = lock['lock'].split(':', 1)[-1], wait_entries(lock)
        paths = row_name not in repo.resources and lock_kind(repo, name) == 'path'

        def satisfied(entry):
            who, _, request = entry.partition(' (')
            if who != wp:
                return False
            if not request:
                return row_name == name or paths and streams.globs_intersect(row_name, name)
            wanted = requested_path(request[:-1])
            return wanted == name or paths and streams.glob_covers(name, wanted)
        rest = [entry for entry in entries if not satisfied(entry)]
        if rest == entries:
            continue
        if lock['holder'] == FREE and not rest:
            update_lock(ws, lock['lock'], remove=True)
        else:
            update_lock(ws, lock['lock'], {'waiting': ', '.join(rest) or FREE})


def acquire(ws, repo, name, wp, note='—', out_of_order=False):
    """Take a lock; when it (or an overlapping one) is busy, queue wp and return the holders. A free lock
    with a queue goes to a queued package; out_of_order grants it to another one, the queue stays."""
    key = lock_key(repo, name)
    busy = lock_conflicts(ws, repo, name, wp)
    if busy:
        for lock in busy:
            queue_wp(ws, lock, wp, name)
        return sorted({lock['holder'] for lock in busy})
    exact = [lock for lock in locks(ws) if lock['lock'] == key]
    if exact and exact[0]['holder'] == wp:
        return []
    if exact:  # a free row that keeps its queue
        waiting = waiting_of(exact[0])
        if waiting and wp not in waiting and not out_of_order:
            queue_wp(ws, exact[0], wp, name)
            return [f'queue ({waiting[0]} first)']
        update_lock(ws, key, {'holder': wp, 'since': now_utc(), 'note': note})
        leave_queues(ws, repo, wp, name)
        return []
    line = row([key, repo.id, wp, now_utc(), FREE, note])
    ws.rewrite_table(ws.status, 'locks', lambda body: body + [line])
    leave_queues(ws, repo, wp, name)
    return []


def release(ws, key, wp):
    """Release a lock held by wp; a lock with a queue stays as a free row keeping the queue."""
    rows = [r for r in locks(ws) if r['lock'] == key]
    if not rows:
        raise OrchError(f'lock {key} is not held')
    if rows[0]['holder'] != wp:
        raise OrchError(f'lock {key} is held by {rows[0]["holder"]}, not {wp}')
    waiting = waiting_of(rows[0])
    if waiting:
        update_lock(ws, key, {'holder': FREE, 'since': now_utc(), 'note': f'released by {wp}'})
    else:
        update_lock(ws, key, remove=True)
    return waiting


def resolve_lock_name(ws, name, wp, repo_id):
    repos, modules, _ = ws.streams()
    if wp:
        _, module, _ = wp_context(ws, wp)
        repo = module.repo
    elif repo_id:
        candidates = {r.id: r for m in modules.values() for r in [m.repo]}
        candidates.update(repos)
        if repo_id not in candidates:
            raise OrchError(f'unknown repo {repo_id}')
        repo = candidates[repo_id]
    else:
        all_repos = {m.repo.key: m.repo for m in modules.values()}
        all_repos.update({r.key: r for r in repos.values()})
        if len(all_repos) != 1:
            raise OrchError('several repositories: pass --wp or --repo')
        repo = next(iter(all_repos.values()))
    return repo, (name if ':' in name else lock_key(repo, name))


def cmd_lock(args):
    ws = Workspace(find_workspace(args.workspace))
    if args.action != 'list':
        ws.require_open(f'lock {args.action}')
    require_table(ws, 'locks')
    if args.action == 'list':
        rows = locks(ws)
        if args.json:
            print(json.dumps(rows, ensure_ascii=False, indent=2))
        elif not rows:
            print('locks: none')
        repos = repos_by_id(ws)
        for r in [] if args.json else rows:
            holder = 'free' if r['holder'] == FREE else f'holder {r["holder"]}'
            repo = repos.get(r['repo'])
            mode = ' (on-demand)' if repo and repo.on_demand(r['lock'].split(':', 1)[-1]) else ''
            print(f'{r["lock"]}{mode} | {holder} | since {r["since"]} | waiting {r["waiting"]}')
        for warning in [] if args.json else stale_on_demand(ws):
            print(f'warning: {warning}')
        return 0
    if not args.name or not args.wp:
        raise OrchError(f'lock {args.action} needs a lock name and --wp')
    repo, key = resolve_lock_name(ws, args.name, args.wp, args.repo)
    name = key.split(':', 1)[1]
    if args.action == 'acquire':
        if repo.on_demand_path(name):
            _, _, meta = wp_context(ws, args.wp)
            if not streams.covered(name, meta['shared']):
                raise OrchError(f'declare {name} in the package Shared paths before taking the lock')
        if args.out_of_order and not args.note:
            raise OrchError('--out-of-order needs --note "<why this package goes before the queue>"')
        holders = acquire(ws, repo, name, args.wp, args.note or '—', args.out_of_order)
        if holders:
            ws.journal(f'{args.wp} waits for lock {key} ({", ".join(holders)})', wp=args.wp,
                       evidence='orch.py lock acquire')
            hint = ('; the lock is free: --out-of-order --note "<why>" grants it before the queue'
                    if holders[0].startswith('queue (') else '')
            print(f'lock {key}: busy ({", ".join(holders)}); {args.wp} queued{hint}', file=sys.stderr)
            return 1
        ws.journal(f'lock {key} acquired' + (' out of the queue order' if args.out_of_order else ''), wp=args.wp,
                   evidence=args.note or 'orch.py lock')
        print(f'lock {key}: held by {args.wp}')
        return 0
    if args.action == 'cancel':
        cancel_wait(ws, key, args.wp)
        return 0
    waiting = release(ws, key, args.wp)
    ws.journal(f'lock {key} released', wp=args.wp, evidence=args.note or 'orch.py lock')
    print(f'lock {key}: released' + (f'; next in queue: {", ".join(waiting)}' if waiting else ''))
    return 0


def dispatch_problems(ws, wp, revision=False):
    """Reasons that forbid dispatching wp now, and the locks it would take."""
    r, module, meta = wp_context(ws, wp)
    problems = []
    # 'answer': the worker stopped with a question and continues in the status it had (#73).
    expected = ('IN_PROGRESS', 'REVISE') if revision == 'answer' else ('REVISE',) if revision else ('READY',)
    if r['status'] not in expected:
        problems.append(f'{wp} is {r["status"]}, not {" or ".join(expected)}')
    rows = ws.wp_rows()
    for dep in meta['depends']:
        status = rows.get(dep, {}).get('status')
        research_wp = meta.get('execution') == 'research'
        satisfied = status in ('ACCEPTED', 'DONE') if research_wp else status in streams.SATISFIED
        if not satisfied:
            expected = 'research report accepted' if research_wp else 'merged'
            problems.append(f'depends on {dep} ({status or "unknown"}), requires {expected}')
    for other, orow in rows.items():
        if other == wp or orow['status'] not in streams.ACTIVE:
            continue
        try:
            _, omodule, ometa = wp_context(ws, other)
        except OrchError:
            continue
        if omodule.repo.key != module.repo.key:
            continue
        if not module.worktree_mode or not omodule.worktree_mode:
            problems.append(f'{other} ({orow["status"]}) is writing in the same repository and one of '
                            'them is the whole repository: one writing session at a time')
        elif omodule.id == module.id:
            problems.append(f'{other} ({orow["status"]}) already runs in stream {module.id}')
        else:
            for a, b in streams.overlap_outside_shared(meta['paths'], ometa['paths'],
                                                       module.repo.shared_paths):
                problems.append(f'paths overlap with {other} outside shared paths: {a} ~ {b}')
    wanted, busy = [], {}
    known, _ = lock_names(module.repo, meta)
    for name in known:
        if module.repo.resource_modes.get(name) == 'sequence':
            if lock_conflicts(ws, module.repo, name, wp):
                problems.append(f'old numbering lock {name} still held; stop/reconcile its writer first')
            runtime_commands.check_sequence(ws, module.repo, name)
            continue
        if module.repo.on_demand(name):
            continue  # taken by a LOCK message while the package runs, not at dispatch
        conflicts = lock_conflicts(ws, module.repo, name, wp)
        wanted.append(name)
        for lock in conflicts:
            busy[lock['lock']] = lock
            problems.append(f'lock {lock["lock"]} is held by {lock["holder"]}'
                            + (f' (overlaps {name})' if lock['lock'] != lock_key(module.repo, name) else ''))
        exact = [l for l in locks(ws) if l['lock'] == lock_key(module.repo, name)]
        if exact and exact[0]['holder'] == FREE and waiting_of(exact[0]) and wp not in waiting_of(exact[0]):
            busy[exact[0]['lock']] = exact[0]
            problems.append(f'lock {exact[0]["lock"]} is free but {waiting_of(exact[0])[0]} is first in its queue')
    if not module.cloud and module.repo.local.is_dir():
        floor = disk_floor(ws)
        free = shutil.disk_usage(module.repo.local).free / 2 ** 30
        if floor and free < floor:
            problems.append(f'{free:.1f} GB free on the disk of repo {module.repo.id}, below disk.min_free_gb {floor}: '
                            'orch.py worktrees --prune, review_clone.sh --cleanup-stale')
    if module.cloud and module.repo.push_deploys:
        if 'staging' not in module.repo.resources:
            problems.append(f'repo {module.repo.id} deploys on every push (push_deploys) but has no `staging` '
                            'resource: a cloud package needs the stand slot while it runs')
        elif 'staging' not in wanted:
            wanted.append('staging')
            for lock in lock_conflicts(ws, module.repo, 'staging', wp):
                busy[lock['lock']] = lock
                problems.append(f'lock {lock["lock"]} (stand slot) is held by {lock["holder"]}')
    wp_path = ws.wp_path(r['wp'])
    if wp_path and wp_path.is_file():
        header_meta = streams.wp_meta(wp_path, module)
        for error in streams.model_errors(f'{wp} header', header_meta.get('model'), header_meta.get('effort'), ws.config.get('client', 'claude')):
            problems.append(f'{error}; fix it with orch.py model {wp} <model> --reason "..."')
    if module.cloud and not module.cloud_environment:
        problems.append(f'module {module.id} runs cloud sessions but no cloud environment is set: ask the owner for '
                        'its name and record it with: orch.py cloud-env "<name>"' +
                        (f' --module {module.id}' if module.raw.get('sessions') == 'cloud' else ''))
    if not module.cloud and running_in_cloud():
        problems.append(CLOUD_LOCAL_REFUSAL)
    if module.cloud and ws.in_repo:
        path = ws.wp_path(r['wp'])
        rel = os.path.relpath(path.resolve(), ws.git_top) if path else None
        streams.git(ws.git_top, 'fetch', '-q', 'origin', ws.workspace_branch)
        shown = streams.git(ws.git_top, 'show', f'origin/{ws.workspace_branch}:{rel}') if rel else None
        if not shown or shown.returncode:
            problems.append(f'{rel} is not on origin/{ws.workspace_branch} yet: run orch.py commit first, '
                            'the cloud session reads the package from there')
        elif shown.stdout != path.read_text(encoding='utf-8'):
            problems.append(f'{rel} on origin/{ws.workspace_branch} differs from the local file: '
                            'run orch.py commit first')
    return problems, wanted, busy, r, module


def claude_start_command(ws, module, wp, use_settings=True, warn=True):
    """Owner start command of a local Claude module session for this WP (header model/effort,
    module settings and permission mode). Shared by dispatch and autonomy `next`."""
    r = ws.wp_rows()[wp]
    path = ws.wp_path(r['wp'])
    text = path.read_text(encoding='utf-8') if path else ''
    meta = streams.wp_meta(path, module) if path and path.is_file() else {}
    model, effort = meta.get('model'), meta.get('effort')
    settings = session_settings.settings_path(ws.root, module.id)
    blocks = [b.strip() for b in re.findall(r'```bash\n(.*?)\n\s*```', text, re.S)]
    commands = [b for b in blocks if b.startswith('cd ') and ' claude ' in b]
    command = streams.apply_model_flags(commands[-1], model, effort) if commands else None
    legacy_prompt = re.search(r'## 5\.[^\n]*\n+```text\n(.*?)\n```', text, re.S)
    if command and legacy_prompt and 'Before implementing, read both' not in command:
        brief = legacy_prompt.group(1)
        command = command.replace(brief, brief + '\n\n' + project_instructions.GUIDANCE)
    if not command:
        slug = path.stem[len(wp) + 1:]
        command = streams.wp_fields(ws.lang, module, wp, slug, str(path.resolve()), ws.tag,
                                    ws.coordinator, models=streams.active_models(ws.config))['START_COMMAND']
        command = streams.apply_model_flags(command, model, effort)
    existing = [e for e in streams.worktrees(module.repo) if e.get('branch') == meta.get('branch')]
    if existing and streams.is_linked_worktree(existing[0]['path']):
        slug = path.stem[len(wp) + 1:]
        prompt = streams.wp_fields(ws.lang, module, wp, slug, str(path.resolve()), ws.tag,
                                   ws.coordinator, models=streams.active_models(ws.config))['START_PROMPT']
        prompt += ('\nUse this existing worktree and branch; skip worktree creation and client-specific '
                   'startup instructions retained in the package from a previous client.\n' + project_instructions.GUIDANCE)
        command = f'cd {shlex_quote(existing[0]["path"])} && claude --name {module.session} {shlex_quote(prompt)}'
        command = streams.apply_model_flags(command, model, effort)
    if command and use_settings:
        command = session_settings.apply_flags(command, settings.resolve(), ws.config.get('permission_mode'))
        expected, _ = session_settings.module_settings(ws.config, ws.root, module, ws.in_repo, SKILL_DIR)
        if warn and (not settings.is_file() or settings.read_text(encoding='utf-8') != session_settings.render(expected)):
            print(f'dispatch: warning: {settings.relative_to(ws.root)} is older than orch.yaml: run orch.py '
                  f'settings {module.id} before handing the command over', file=sys.stderr)
    if command:
        command = session_settings.shell_command(command, ws.config.get('shell'))
    return command


def cmd_dispatch(args):
    ws = Workspace(find_workspace(args.workspace))
    state_version = runtime_commands.state_version(ws)
    routing = None
    if ws.config.get('client') == 'codex' or (ws.config.get('client', 'claude') == 'claude' and (
            args.json or (ws.root / 'orchestration/sessions.json').is_file())):
        import autonomy
        _, routing = autonomy.registry(ws)
        if args.json or (routing['autonomy']['enabled'] and not args.owner_launch):
            return autonomy.cmd_dispatch(args)
        if routing['autonomy']['enabled']:
            autonomy.owner(routing, args.coordinator, args.generation)
            plan = autonomy.next_actions(ws)
            if not any(a.get('wp') == args.wp and a['kind'] == 'owner' for a in plan['actions']):
                raise OrchError('owner launch is blocked or an existing session is available; inspect next --json')
    ws.require_open('dispatch')
    wp = args.wp
    problems, wanted, busy, r, module = dispatch_problems(ws, wp)
    is_codex = ws.config.get('client') == 'codex'
    settings = codex_adapter.settings_path(ws.root, module.id) if is_codex else session_settings.settings_path(ws.root, module.id)
    use_settings = not module.cloud and not args.live and not args.no_settings
    if use_settings and not settings.is_file():
        raise OrchError(f'{settings.relative_to(ws.root)} is missing: run orch.py settings {module.id} (the session '
                        'starts with --settings <that file>); --no-settings keeps the pre-0.6.0 start command')
    _, _, meta0 = wp_context(ws, wp)
    known, unknown = lock_names(module.repo, meta0)
    module_research = False
    if meta0.get('execution') == 'research':
        import autonomy
        import research
        record = autonomy.registry(ws)[1].get('research', {}).get(wp)
        module_research = research.module_executor(record)
        if not module_research or record['phase'] != 'ready' or args.live or module.cloud:
            problems.append('dispatch of research requires a ready local contract with executor: module')
    if args.dry_run:
        for other, orow in ws.wp_rows().items():
            if other == wp or orow['status'] != 'READY':
                continue
            _, omodule, ometa = wp_context(ws, other)
            if omodule.repo.key == module.repo.key:
                for x in meta0['shared']:
                    for y in ometa['shared']:
                        if streams.patterns_overlap(x, y):
                            print(f'planned collision with {other}: {x} ~ {y}; serialize or narrow paths', file=sys.stderr)
    for name in unknown:
        print(f'dispatch: warning: `{name}` in the Shared paths or Resources row is not a lock of repo '
              f'{module.repo.id} (not in its shared_paths or resources): ignored', file=sys.stderr)
    on_demand = [n for n in known if module.repo.on_demand(n)]
    if on_demand:
        print(f'dispatch: on-demand locks, taken when the session sends LOCK: {", ".join(on_demand)}', file=sys.stderr)
    if wanted:
        require_table(ws, 'locks')
    if problems:
        for problem in problems:
            print(f'dispatch refused: {problem}', file=sys.stderr)
        if not args.dry_run:
            for lock in busy.values():
                for name in wanted:
                    if name == lock['lock'].split(':', 1)[-1] or lock['holder'] != FREE and lock_collides(module.repo, lock, name):
                        queue_wp(ws, lock, wp, name)
            ws.journal(f'dispatch of {wp} refused: ' + '; '.join(problems), wp=wp,
                       evidence='orch.py dispatch')
            if busy:
                print(f'queued: {wp} waits in the lock table for ' + ', '.join(busy), file=sys.stderr)
        return 1
    path = ws.wp_path(r['wp'])
    text = path.read_text(encoding='utf-8') if path else ''
    meta = streams.wp_meta(path, module) if path and path.is_file() else {}
    model, effort = meta.get('model'), meta.get('effort')
    if module.cloud:
        prompt = re.search(r'## 5\.[^\n]*\n+```text\n(.*?)\n```', text, re.S)
        prompt = prompt.group(1).strip() if prompt else f'{wp}: no start prompt in section 5'
        if args.inline or not ws.in_repo:
            prompt = prompt + '\n\n---\n' + text.strip()
        handover = streams.cloud_block(ws.lang, wp, module, prompt, model, effort)
    elif is_codex:
        runtime_commands.check_capabilities(ws)
        handover = codex_adapter.launch(ws, module, wp, meta)
        if args.live:
            print('Use session send to queue the task to a registered thread; dispatch does not claim delivery.')
    else:
        command = claude_start_command(ws, module, wp, use_settings)
        if args.live:
            rel = path.relative_to(ws.root) if path else wp
            handover = f'[{ws.tag}] TASK {wp} :: {r["title"]} :: ref={ws.root / rel}'
        else:
            handover = command or f'{wp}: no start command in the work package; use its Start prompt section'
    tmux_target = None
    if not is_codex and not module.cloud and not args.live and not args.dry_run and command and use_settings:
        import autonomy
        import claude_adapter
        if ws.config.get('claude_tmux') is not None:
            _, terminal_registry = autonomy.registry(ws)
            if wp in terminal_registry.get('tmux_windows', {}):
                raise OrchError(f'{wp} already has a tmux reservation; reconcile its window before another launch')
            if terminal_registry['autonomy']['enabled']:
                tmux_target = claude_adapter.tmux_target(ws, decision_ids(ws))
            if tmux_target and not claude_adapter.settings_current(ws, module):
                raise OrchError('refresh the generated Claude module settings with orch.py settings before tmux launch')
    model_note = f'model {model or "owner default"}' + (f', effort {effort}' if effort else '')
    if args.dry_run:  # never writes anything, for any kind of module
        print(f'dispatch {wp}: ok (dry run); locks to take: {", ".join(wanted) or "none"}; {model_note}')
        print(handover)
        return 0
    with state_io.transaction(ws.root):
        if runtime_commands.state_version(ws) != state_version:
            raise OrchError("program state changed during external checks; retry from current files")
        if routing and routing['autonomy']['enabled']:
            autonomy.owner(autonomy.registry(ws)[1], args.coordinator, args.generation)
        for name in wanted:
            if acquire(ws, module.repo, name, wp, 'dispatch'):
                raise OrchError(f'lock {name} became busy during dispatch; nothing handed over')
        wanted = [lock_key(module.repo, n) for n in wanted]
        if module_research or tmux_target:
            _, data = autonomy.registry(ws)
            if module_research:
                request = f'{wp}:module:round1'
                data['research'][wp] = research.start_module(ws, data['research'][wp], wp, request)
            if tmux_target:
                windows = data.setdefault('tmux_windows', {})
                if wp in windows:
                    raise OrchError(f'{wp} already has a tmux reservation; inspect next --json')
                windows[wp] = {**tmux_target, 'window': None}
            autonomy.persist(ws, data)
        evidence = ('tmux launch reserved' if tmux_target else
                    'cloud session prompt handed to the owner' if module.cloud else
                    'TASK message to live session' if args.live else 'start command handed to the owner')
        cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status', text='DISPATCHING', quiet=True,
                                   evidence=evidence + f'; {model_note}' + (f'; locks {", ".join(wanted)}' if wanted else '')))
    if tmux_target:
        window = claude_adapter.tmux_start(tmux_target, wp, handover)
        if not window:
            raise OrchError(f'{wp}: tmux launch outcome is unknown; inspect the target session before any retry')
        with state_io.transaction(ws.root):
            _, data = autonomy.registry(ws)
            data['tmux_windows'][wp]['window'] = window
            autonomy.persist(ws, data)
            ws.journal(f'{wp}: Claude terminal opened in tmux window {window}', wp=wp, evidence='orch.py dispatch')
        print(f'{wp}: Claude terminal opened in tmux window {window}')
        return 0
    print(handover)
    return 0


def cmd_merge(args):
    ws = Workspace(find_workspace(args.workspace))
    if args.action != 'list':
        ws.require_open(f'merge {args.action}')
    require_table(ws, 'merge')
    _, _, rows = ws.table(ws.status, 'merge')
    if args.action == 'list':
        queued = [q for q in rows if q['status'] == 'queued']
        if args.json:
            print(json.dumps(queued, ensure_ascii=False, indent=2))
            return 0
        if not queued:
            print('merge queue: empty')
        for q in queued:
            print(f'{q["n"]}. {q["repo"]} {q["wp"]} {q["pr"]} (rebase after {q["rebase_after"]})')
        return 0
    if not args.wp:
        raise OrchError(f'merge {args.action} needs a WP')
    _, module, _ = wp_context(ws, args.wp)
    if args.action == 'add':
        guard_new_delivery(ws, args.wp)
        if any(q['wp'] == args.wp and q['status'] == 'queued' for q in rows):
            raise OrchError(f'{args.wp} is already in the merge queue')
        if args.pr:  # validated before anything is written
            args.pr = pr_cell(ws, args.wp, args.pr)
        same = [q for q in rows if q['repo'] == module.repo.id and q['status'] == 'queued']
        after = same[-1]['wp'] if same and module.repo.merge_policy == 'sequential' else '—'
        number = runtime_commands.allocate(ws, 'MERGE', max([int(q['n']) for q in rows if q['n'].isdigit()], default=0) + 1)
        line = row([number, module.repo.id, args.wp, args.pr or '—', after, 'queued'])
        ws.rewrite_table(ws.status, 'merge', lambda body: body + [line])
        ws.journal(f'{args.wp} queued for merge ({module.repo.merge_policy})', wp=args.wp,
                   evidence=args.pr or '—')
        if args.pr and ws.wp_rows().get(args.wp, {}).get('pr') in ('—', '', None):
            cmd_set(argparse.Namespace(workspace=str(ws.root), wp=args.wp, column='pr', text=args.pr, quiet=True,
                                       evidence=None))
        print(f'{args.wp}: merge queue position {number}' + (f', rebase after {after}' if after != '—' else ''))
        return 0
    queued = [q for q in rows if q['wp'] == args.wp and q['status'] == 'queued']
    if not queued:
        raise OrchError(f'{args.wp} is not queued for merge')
    new_status = 'merged' if args.action == 'done' else 'dropped'

    def transform(body):
        out = []
        for line in body:
            cells = split_row(line)
            if cells and cells[2] == args.wp and cells[5] == 'queued':
                cells[5] = new_status
                line = '| ' + ' | '.join(cells) + ' |'
            out.append(line)
        return out
    ws.rewrite_table(ws.status, 'merge', transform)
    released, kept, waiting = [], [], []
    if args.action == 'done' and ws.has_table(ws.status, 'locks'):
        resources = {lock_key(module.repo, n) for n in module.repo.resources}
        for lock in locks(ws):
            if lock['holder'] != args.wp:
                continue
            if lock['lock'] in resources:
                kept.append(lock['lock'])
            else:
                for w in release(ws, lock['lock'], args.wp):
                    waiting.append(f'{w} (waits for {lock["lock"]})')
                released.append(lock['lock'])
    ws.journal(f'{args.wp} {new_status} in the merge queue' +
               (f'; released {", ".join(released)}' if released else ''), wp=args.wp,
               evidence=args.evidence or '—')
    nxt = [q for q in rows if q['repo'] == module.repo.id and q['status'] == 'queued' and q['wp'] != args.wp]
    print(f'{args.wp}: {new_status}' + (f'; released {", ".join(released)}' if released else ''))
    if kept:
        print(f'still held (release after verification): {", ".join(kept)}')
    if waiting:
        print(f'waiting for the released locks (dispatch them now): {", ".join(waiting)}')
    if nxt:
        print(f'next: rebase {nxt[0]["wp"]} on the new base after the green deploy and health check')
    return 0


def file_findings(wp, meta, repo, files, held, reviewed=()):
    """Findings for the files a package's branch changes: outside its paths, shared paths
    undeclared or changed without the package holding the lock."""
    found = []
    fragment = f'{repo.ledger_dir}/{wp}.md'
    for f in files:
        if f == fragment:
            continue  # the package's own ledger fragment (ledger_paths, 0.21.0)
        if streams.matches_any(f, repo.shared_paths) or streams.matches_any(f, meta['shared']):
            if not streams.matches_any(f, meta['shared']):
                found.append(f'{wp}: shared path {f} changed but not declared')
            elif f not in reviewed and not streams.matches_any(f, held):
                found.append(f'{wp}: shared path {f} changed without the lock')
        elif not streams.matches_any(f, meta['paths']):
            if streams.matches_any(f, meta.get('conditional') or []):
                found.append(f'{wp}: {f} is a conditional path: accepted only when a test failed because of this '
                             'package; the session says which')
            else:
                found.append(f'{wp}: {f} is outside the allowed paths')
    return found


def trial_merge(repo, base, sha):
    """Files a merge of sha into base conflicts in ([] when clean); None when git cannot tell (before 2.38).
    Read-only: `git merge-tree --write-tree` writes objects, never a ref, the index or a worktree."""
    result = streams.git(repo.local, 'merge-tree', '--write-tree', '--name-only', '--no-messages', base, sha)
    if result.returncode == 0:
        return []
    if result.returncode == 1:
        return sorted({line.strip() for line in result.stdout.split('\n')[1:] if line.strip()})
    return None


def generated_changes(repo, files):
    """[(generated entry, changed files)] for the generated paths a package changes."""
    found = []
    for entry in repo.generated:
        changed = [f for f in files if streams.matches_any(f, entry['paths'])]
        if changed:
            found.append((entry, changed))
    return found


def regeneration_test(entry):
    """The clone test that proves generated files: regenerate, then no difference in their paths."""
    paths = ' '.join(shlex_quote(':(glob)' + p) for p in entry['paths'])
    return f'{entry["command"]} && git diff --exit-code -- {paths}'


def run_checks(repo, branches):
    """The repository's own check commands (contract in SKILL.md); failures become findings."""
    found = []
    if not repo.checks or not repo.local.is_dir():
        return found
    env = {**os.environ, 'ORCH_BASE_REF': streams.base_ref(repo), 'ORCH_BRANCHES': ' '.join(branches)}
    for check in repo.checks:
        try:
            result = subprocess.run(check, shell=True, cwd=repo.local, env=env, encoding='utf-8', errors='replace',
                                    capture_output=True, timeout=300)
        except subprocess.TimeoutExpired:
            found.append(f'{repo.id}: `{check}` timed out')
            continue
        if result.returncode:
            out = (result.stdout + result.stderr).strip().split('\n')[:5]
            found.append(f'{repo.id}: `{check}` failed: ' + ' / '.join(out))
    return found


def review_auto(ws, wp, module, meta, ref):
    """Automatic review findings for one package at ref: paths, shared paths and locks, a stale
    merge-base, repository checks. Returns (sha, files, findings) with findings as (kind, text)."""
    repo = module.repo
    resolved = streams.resolve_ref(repo, ref)
    if resolved is None:
        raise OrchError(f'{ref} not found in {repo.path} (fetch it or pass --ref <sha>)')
    sha = streams.git(repo.local, 'rev-parse', resolved).stdout.strip()
    base = streams.base_ref(repo)
    diff = streams.git(repo.local, 'diff', '--name-only', '-z', f'{base}...{sha}')
    if diff.returncode:
        raise OrchError(f'cannot inspect package paths at {sha}: {diff.stderr.strip()}')
    files = [path for path in diff.stdout.split('\0') if path]
    held = [l['lock'].split(':', 1)[-1] for l in locks(ws) if l['holder'] == wp and l['repo'] == repo.id]
    reviewed = set()
    if any(mode == 'on-demand' for mode in repo.path_modes.values()):
        receipt = f'on-demand path reviewed {repo.id}:'
        for record in ws.table(ws.status, 'journal')[2]:
            if plain_id(record['wp']) == wp and record['evidence'] == sha and record['event'].startswith(receipt):
                reviewed.add(record['event'][len(receipt):])
    reviewed_files = {path for path in files if os.fsencode(path).hex() in reviewed}
    findings = [('paths', t) for t in file_findings(wp, meta, repo, files, held, reviewed_files)]
    for f in files:
        if streams.matches_any(f, repo.ledger_paths):
            findings.append(('ledger', f'{wp}: {f} is a shared ledger: write the entry to {repo.ledger_dir}/{wp}.md '
                                       'instead; orch.py ledger apply merges the fragments under the lock'))
    for entry, changed in generated_changes(repo, files):
        findings.append(('generated', f'{wp}: changes generated files {", ".join(changed[:5])}: the clone test '
                                      f'regenerates them with `{entry["command"]}` and must leave no difference; a '
                                      'content finding on them closes only by that test'))
    conflicts = trial_merge(repo, base, sha)
    if conflicts:
        findings.append(('conflict', f'{wp}: merging {sha[:10]} into {base} conflicts in {len(conflicts)} files: '
                                     + ', '.join(conflicts[:10]) + f' - return with a base-merge-only note: merge {base} '
                                     'into the branch, resolve only these conflicts, change nothing else, re-run the tests'))
    mb, behind, overlapping = streams.merge_base_report(repo, sha, files)
    if behind:
        if overlapping:
            findings.append(('merge-base', f'{wp}: branch point {mb[:10]} is {behind} commits behind {base}, which '
                                           f'changed {len(overlapping)} of the branch\'s files since: '
                                           + ', '.join(overlapping[:10]) + ' - rebase and re-run the tests'))
        else:
            findings.append(('merge-base', f'{wp}: branch point {mb[:10]} is {behind} commits behind {base} '
                                           '(no overlapping files) - rebase before merge'))
    findings.extend(('check', t) for t in run_checks(repo, [sha]))
    return sha, files, findings


REPORT_TEXT = {
    'en': {'none': 'none found', 'blocks': 'review finding, blocks production (gate P3)', 'kinds': {'paths': 'paths and locks', 'merge-base': 'merge-base',
                                          'check': 'repository check', 'conflict': 'trial merge',
                                          'ledger': 'shared ledger', 'generated': 'generated files'},
           'criteria': ('| Criterion | Text | Result | Evidence |', '<met / not met / not checked>', '<evidence>',
                        'none in the package'),
           'reference': ('\n## Reference / ours\n\n<pairs: reference (screen, file or URL) -> ours, with screenshots '
                         'or paths; a line `deviation: <what differs>` opens an owner item at review-finish>\n')},
    'ru': {'none': 'не найдено', 'blocks': 'находка ревью, блокирует прод (гейт P3)', 'kinds': {'paths': 'пути и замки', 'merge-base': 'merge-base',
                                          'check': 'проверка репозитория', 'conflict': 'пробное слияние',
                                          'ledger': 'общий реестр', 'generated': 'производные файлы'},
           'criteria': ('| Критерий | Текст | Итог | Доказательство |', '<выполнен / не выполнен / не проверялся>',
                        '<доказательство>', 'в пакете нет'),
           'reference': ('\n## Эталон / наш\n\n<пары: эталон (экран, файл или URL) -> наш, со снимками или путями; '
                         'строка `deviation: <что отличается>` открывает пункт владельцу в review-finish>\n')},
}
REFERENCE_HEADINGS = ('## Reference / ours', '## Эталон / наш')
VERBATIM_HEADINGS = ('## Reviewer report (verbatim)', '## Отчёт рецензента (дословно)')
ACCEPTANCE_TITLES = ('# Coordinator acceptance', '# Приёмка координатором')


def wp_file(ws, wp):
    """The work package file of a plain id (WP-X-01), or None."""
    row = ws.wp_rows().get(wp)
    return ws.wp_path(row['wp']) if row else None


def criteria_table(ws, wp):
    text = REPORT_TEXT[ws.lang]['criteria']
    path = wp_file(ws, wp)
    items = acceptance.criteria_ids(path.read_text(encoding='utf-8')) if path and path.is_file() else []
    if not items:
        return text[3]
    rows = [text[0], '|---|---|---|---|']
    rows += [f'| {cid} | {body.replace("|", chr(92) + "|")} | {text[1]} | {text[2]} |' for cid, body in items]
    return '\n'.join(rows)


def template_placeholders():
    """Placeholder lines of the report templates: a report still holding one is not filled."""
    lines = set()
    for lang in ('en', 'ru'):
        for name in ('review-report.md', 'coordinator-acceptance.md'):
            path = TEMPLATES / lang / name
            if path.is_file():
                lines |= {line.strip() for line in path.read_text(encoding='utf-8').splitlines()
                          if line.strip().startswith('<') and len(line.strip()) > 3}
        lines |= {line.strip() for line in REPORT_TEXT[lang]['reference'].splitlines() if line.strip().startswith('<')}
    return lines


def unfilled(text):
    """Lines of a review or acceptance report that are still template placeholders."""
    placeholders = template_placeholders()
    tokens = ('<ACCEPTED | REVISE>',) + tuple(REPORT_TEXT[lang]['criteria'][1] for lang in REPORT_TEXT)
    return [line.strip() for line in text.splitlines()
            if line.strip() in placeholders or any(token in line for token in tokens)
            or re.search(r'\{\{[A-Z_]+\}\}', line)]


def reviewer_section(text, heading):
    """A section of the reviewer's result by its title, whatever the level and numbering of the heading."""
    title = heading.lstrip('# ')
    found = re.search(r'(?im)^(#{1,5})\s*(?:\d+[.)]\s*)?[*_]*' + re.escape(title) + r'[*_:]*[ \t]*\n', text)
    if not found:
        return None
    rest = re.split(r'(?m)^#{1,' + str(len(found.group(1))) + r'}\s|^```json findings', text[found.end():], maxsplit=1)[0]
    return rest.strip() or None


def report_section(text, heading):
    """Body of a `## heading` section (up to the next heading of the same or a higher level), or None."""
    match = re.search(r'(?ms)^' + re.escape(heading) + r'[ \t]*\n(.*?)(?=^#{1,3} |\Z)', text)
    return match.group(1).strip() if match else None


def cmd_review_start(args):
    """Start a review round: automatic findings, report skeleton, clone command, status REVIEW."""
    ws = Workspace(find_workspace(args.workspace))
    state_version = runtime_commands.state_version(ws)
    ws.require_open('review-start')
    wp = args.wp
    r, module, meta = wp_context(ws, wp)
    if args.pr:  # validated and normalized before any file or table is written
        args.pr = pr_cell(ws, wp, args.pr)
        guard_new_delivery(ws, wp, args.pr)
    if not module.repo.local.is_dir():
        raise OrchError(f'{module.repo.path} is not available locally: clone it (read-only) or pass --workspace '
                        'from a place where it is')
    if not args.no_fetch:  # updates the remote-tracking refs of the module repository
        fetched = streams.git(module.repo.local, 'fetch', '-q', 'origin')
        if fetched.returncode:
            raise OrchError(f'git fetch origin failed in {module.repo.path}: {fetched.stderr.strip()} '
                            '(pass --no-fetch to review the refs as they are)')
    warnings = []
    ref = args.ref
    if not ref:
        branch = meta['branch']
        if not branch or not streams.ref_exists(module.repo.local, f'origin/{branch}'):
            raise OrchError(f'{wp}: no pushed branch origin/{branch or "?"}; pass --ref <PR head sha>')
        ref = f'origin/{branch}'
        local = streams.git(module.repo.local, 'rev-parse', '--verify', '-q', branch).stdout.strip()
        remote = streams.git(module.repo.local, 'rev-parse', ref).stdout.strip()
        if local and local != remote:
            warnings.append(f'local branch {branch} ({local[:10]}) differs from {ref} ({remote[:10]}); '
                            f'reviewing {ref} - pass --ref <PR head sha> to be explicit')
    sha, files, findings = review_auto(ws, wp, module, meta, ref)
    plan = review_policy.plan_round(ws, wp, sha, args.round, review_policy.after_acceptance(ws, wp, module, sha))
    args.round = plan['number']
    base = streams.base_ref(module.repo)
    base_sha = streams.git(module.repo.local, 'rev-parse', base).stdout.strip()
    text = REPORT_TEXT[ws.lang]
    auto = '\n'.join(f'- **{text["kinds"][k]}**: {t}' for k, t in findings) or f'- {text["none"]}'
    stat = streams.git(module.repo.local, 'diff', '--shortstat', f'{base}...{sha}').stdout.strip()
    revision = ''
    if args.since:
        old = streams.resolve_ref(module.repo, args.since)
        if old is None:
            raise OrchError(f'--since {args.since} not found')
        revision = (f'git -C {module.repo.path} range-diff {base}..{old} {base}..{sha}'
                    if streams.git(module.repo.local, 'merge-base', '--is-ancestor', old, sha).returncode
                    else f'git -C {module.repo.path} diff {old} {sha}')
    date = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%d')
    reports = ws.root / 'reports'
    kind = 'acceptance' if getattr(args, 'coordinator_acceptance', False) else 'review'
    name = f'{wp.lower()}-{kind}-{date}' + (f'-r{args.round}' if args.round > 1 else '') + '.md'
    if plan['resume'] and f'-{kind}-' in plan['resume']:
        name = Path(plan['resume']).name  # The unfinished round goes on under its number and report.
    path = reports / name
    if path.exists() and not (plan['resume'] and unfilled(path.read_text(encoding='utf-8'))):
        raise OrchError(f'reports/{name} exists already')
    template = (TEMPLATES / ws.lang / ('coordinator-acceptance.md' if kind == 'acceptance' else 'review-report.md')
                ).read_text(encoding='utf-8')
    extra = {'CRITERIA': criteria_table(ws, wp),
             'REFERENCE': REPORT_TEXT[ws.lang]['reference'] if ws.config.get('reference_ui') else ''}
    if kind == 'acceptance':
        policy = coordinator_acceptance_policy(ws, wp, meta)
        extra.update(CLASS=meta.get('class') or '—', DECISION=policy['decision'],
                     SUITES=required_suites(policy, files))
    for entry, _ in generated_changes(module.repo, files):
        warnings.append(f'generated files changed: the clone command proves them with `{regeneration_test(entry)}`')
    import autonomy
    escalation = None
    last_rework = review_policy.escalation_round(review_policy.policy(ws.config))
    if 1 <= last_rework <= plan['used'] and plan['used'] > 1 and not (autonomy.local_roles(ws) and ws.config.get('continuation') == 'auto'):
        target, how = escalation_restart(ws, module, wp)
        escalation = (f'round {plan["used"]}: if the same REVISE items are still open after this review, restart the '
                      f'module session on {target}: {how} (setting the package to REVISE opens the owner item)')
        warnings.append(escalation)
    base_label = f'{module.repo.base} @ {base_sha[:10]}'
    if escalation:
        auto += f'\n- **escalation**: {escalation}'
    body = fill(template, {'WP': wp, 'PR': args.pr or r['pr'], 'SHA': sha[:10], 'BASE': base_label, 'DATE': today(),
                           'ROUND': str(args.round), 'LIMIT': f'{plan["used"]} / {plan["limit"]}', 'FILES': str(len(files)), 'STAT': stat or '—',
                           'AUTO': auto, 'REVISION': revision or '—', **extra})
    with state_io.transaction(ws.root):
        if runtime_commands.state_version(ws) != state_version:
            raise OrchError("program state changed during external checks; retry from current files")
        if path.exists():
            runtime_commands.save(path, body)
        else:
            safe_edit.create(path, body)
        review_policy.record_start(ws, wp, plan, sha, f'reports/{path.name}', kind)
        repo = module.repo
        for lock in locks(ws):
            lock_name = lock['lock'].split(':', 1)[-1]
            if lock['holder'] == wp and lock['repo'] == repo.id and repo.on_demand_path(lock_name):
                for changed in files:
                    if streams.matches_any(changed, [lock_name]) and streams.matches_any(changed, meta['shared']):
                        ws.journal(f'on-demand path reviewed {repo.id}:{os.fsencode(changed).hex()}', wp=wp, evidence=sha)
                release(ws, lock['lock'], wp)
        if args.pr:
            cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='pr', text=args.pr, quiet=True,
                                       evidence=None))
        if r['status'] in ('DISPATCHING', 'IN_PROGRESS', 'REVISE') or r['status'] == 'ACCEPTED' and \
                not sha.startswith(accepted_revision(ws, wp)[0] or sha):  # A new head after the acceptance.
            cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status', text='REVIEW', quiet=True,
                                       evidence=f'{sha[:10]}; report reports/{name}', internal=True))
        else:
            ws.journal(f'{wp}: review round {args.round} started at {sha[:10]}', wp=wp,
                       evidence=f'reports/{name}')
    origin = streams.git(module.repo.local, 'config', '--get', 'remote.origin.url').stdout.strip()
    tests = module.tests if isinstance(module.tests, dict) else {'full': module.tests or []}
    commands = [c for c in streams.as_list(tests.get('scoped')) + streams.as_list(tests.get('full'))]
    clone = [f'ORCH_MAIN_CHECKOUT={module.repo.local}', 'bash', str(SKILL_DIR / 'scripts' / 'review_clone.sh'),
             '--repo', origin or str(module.repo.local), '--sha', sha]
    for c in module.repo.review_setup:
        clone += ['--setup', c]
    for c in commands:
        clone += ['--test', c]
    for entry, _ in generated_changes(module.repo, files):
        clone += ['--test', regeneration_test(entry)]
    result = {'wp': wp, 'sha': sha, 'base': base_label, 'files': files, 'stat': stat, 'report': str(path),
              'warnings': warnings, 'round': plan['number'], 'rounds_used': plan['used'], 'round_limit': plan['limit'],
              'reviewer_context': review_policy.reviewer_context(ws, wp),
              'severity_scale': str(SKILL_DIR / 'references' / 'severity.md'),
              'findings': [{'kind': k, 'finding': t} for k, t in findings],
              'clone_command': ' '.join(shlex_quote(c) for c in clone), 'revision_diff': revision or None}
    if args.json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    for warning in warnings:
        print(f'warning: {warning}')
    if escalation:
        print(f'escalation: {escalation}')
    print(f'round {plan["number"]}: review {plan["used"]} of {plan["limit"]}'
          + ('' if plan['counted'] else ' (base merge after acceptance: uses no round)'))
    print(result['reviewer_context'])
    print(f'rate every finding by {result["severity_scale"]}')
    print(f'review {wp} at {sha[:10]} against {base_label}: {stat or "no changes"}')
    print(f'report: {path}')
    for k, t in findings:
        print(f'[{k}] {t}')
    if not findings:
        print('automatic findings: none')
    print(f'clone and tests: {result["clone_command"]}')
    if revision:
        print(f'revision diff: {revision}')
    return 0


def redact(text):
    """Mask secret-looking fragments in command output before it reaches a report."""
    for pattern in SECRET_PATTERNS:
        text = pattern.sub('[redacted]', text)
    return text


def pr_url(value, repo=None):
    """The PR URL in a WP row cell; a bare number (`#87`, `87`) is expanded by the repository's origin, so
    cells written before 0.9.1 work as they are."""
    match = re.search(r'https?://\S+/pull/\d+', value or '')
    if match:
        return match.group(0)
    number = re.fullmatch(r'\s*#?(\d+)\s*(\(accepted [0-9a-f]{7,40}\))?\s*', value or '')
    return pr_from_number(repo, number.group(1)) if number and repo is not None else None


def verify_plan(ws, module, env):
    """(checks, notes): the planned checks of one environment, in order."""
    checks = [('deploy', wf) for wf in verification.workflows(module, env)]
    url, pattern = verification.version_source(module, env)
    if url:
        checks.append(('version', url + (f' ~ /{pattern}/' if pattern else '')))
    checks += [('command', c) for c in verification.commands(module, env)]
    return checks


def repo_base(module):
    return module.repo.base


def next_bug(ws):
    numbers = [int(m.group(1)) for p in (ws.root / 'bugs').glob('BUG-*.md')
               if (m := re.match(r'BUG-(\d+)', p.name))]
    return runtime_commands.allocate(ws, 'BUG', max(numbers, default=0) + 1)


def write_bug(ws, wp, module, env, sha, report_rel, failed):
    t = verification.TEXT[ws.lang]
    number = next_bug(ws)
    rel = f'bugs/BUG-{number}-verify-{wp.lower()}-{env}.md'
    fmt = {'wp': wp, 'env': env, 'sha': sha[:10] if sha else '?', 'date': today(), 'report': report_rel}
    field, *heads = t['heads']
    lines = [f'# BUG-{number} — {t["bug_title"].format(**fmt)}', '', f'| {field} |', '|------|----------|',
             f'| {heads[0]} | {t["bug_found"].format(**fmt)} |', f'| {heads[1]} | {env.upper()}, `{fmt["sha"]}` |',
             f'| {heads[2]} | {module.id} |', f'| {heads[3]} | {t["bug_severity"]} |',
             f'| {heads[4]} | {t["bug_status"]} ({wp}) |', '', f'## {heads[5]}', '', t['bug_symptom'], '']
    lines += [f'- {r["kind"]}: `{r["target"]}` -> {r["exit"]}: ' + (' / '.join(r['output']) or '—') for r in failed]
    lines += ['', f'## {heads[6]}', '', '1. ' + t['bug_repro'].format(**fmt), '', f'## {heads[7]}', '',
              t['bug_expected'].format(**fmt), '', f'## {heads[8]}', '', f'[{report_rel}](../{report_rel})', '',
              f'## {heads[9]}', '', t['bug_cause'], '']
    safe_edit.create(ws.root / rel, '\n'.join(lines))
    return rel


def _cmd_verify(args):
    """Verify a package on test or prod by facts: deploy run for the SHA, served version, verify commands."""
    ws = Workspace(find_workspace(args.workspace))
    state_version = runtime_commands.state_version(ws)
    if args.list:
        return verify_list(ws)
    if not args.wp or not args.env:
        raise OrchError('verify needs a WP and --env test|prod (or --list)')
    ws.require_open('verify')
    wp, env = args.wp, args.env
    r, module, meta = wp_context(ws, wp)
    checks = verify_plan(ws, module, env)
    if not checks:
        raise OrchError(f'nothing to verify on {env} for module {module.id}: set verify_{env} (read-only commands), '
                        f'version_url or deploy_workflows in orch.yaml')
    accepted = env == 'test' and r['status'] == 'ACCEPTED'
    if r['status'] not in verification.VERIFIABLE[env] and not accepted:
        raise OrchError(f'{wp} is {r["status"]}: verify --env {env} needs one of '
                        f'{", ".join(verification.VERIFIABLE[env])}'
                        + (' (or ACCEPTED with a merged PR)' if env == 'test' else ''))
    branch = verification.branch(module, env)
    pr = pr_url(r['pr'], module.repo)
    target = verification.TARGET[env]
    if args.dry_run:  # never runs a check, never calls gh, never writes
        sha = args.sha or (f'merge commit of {pr} (gh)' if pr else 'unknown: pass --sha')
        print(f'verify {wp} --env {env} (dry run): SHA {sha}, branch {branch}, '
              f'timeout {verification.timeout(ws.config)} s')
        for i, (kind, what) in enumerate(checks, 1):
            print(f'{i}. {kind}: {what}')
        if accepted:
            print(f'{wp} is ACCEPTED: first confirms through gh that {pr or "its PR"} is merged, then sets MERGED')
        if env == 'prod' and branch != repo_base(module):
            print(f'expected SHA on prod: the tip of origin/{branch} when it contains the merge commit (else pass --sha)')
        print(f'automatic PASS -> VERIFYING; finalize PASS -> {target}' + (' (kept: already later)' if r['status'] in verification.LATER[env] else '')
              + f'; FAIL -> status stays {r["status"]}, a defect in bugs/, a journal line')
        return 0
    repo = module.repo
    if not repo.local.is_dir():
        raise OrchError(f'{repo.path} is not available locally: verify runs in the repository\'s main checkout')
    explicit_sha = resolve_commit(repo, args.sha) if args.sha else None
    needs_gh = any(k == 'deploy' for k, _ in checks) or not args.sha or accepted
    name = streams.origin_name(repo)
    if needs_gh and not shutil_which('gh'):
        raise OrchError('verify needs gh for workflow runs and merge commits (gh auth login), or: pass --sha <sha> '
                        'and leave deploy_workflows empty for this environment; runs can also be read with the '
                        'session\'s GitHub tools and recorded by hand')
    if needs_gh and not name:
        raise OrchError(f'{repo.path} has no hosted origin: deploy runs and merge commits need one; pass --sha')
    if accepted:
        if not pr:
            raise OrchError(f'{wp} is ACCEPTED and has no PR link: record it (orch.py set {wp} pr <url>) or set MERGED '
                            'with evidence first')
        try:
            state, oid = verification.pr_state(name, pr)
        except RuntimeError as error:
            raise OrchError(f'{wp}: cannot read {pr}: {error}')
        if state != 'MERGED':
            raise OrchError(f'{wp} is ACCEPTED and {pr} is {state or "unknown"}, not merged: verify after the merge')
        with state_io.transaction(ws.root):
            if runtime_commands.state_version(ws) != state_version:
                raise OrchError('program state changed during PR verification; retry')
            cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status', text='MERGED', quiet=True,
                                       evidence=f'gh pr view {pr}: MERGED at {(oid or "?")[:10]}'))
            state_version = runtime_commands.state_version(ws)
        r = dict(r, status='MERGED')
    sha = explicit_sha
    if not sha:
        if not pr:
            raise OrchError(f'{wp} has no PR link in the WP table: pass --sha <deployed sha>')
        try:
            sha = verification.merge_commit(name, pr)
            if env == 'prod' and branch != repo_base(module):
                sha = verification.prod_tip(repo, branch, sha)
        except RuntimeError as error:
            raise OrchError(f'{wp}: {error}; pass --sha <deployed sha>')
    sha = resolve_commit(repo, sha)
    url = verification.base_url(module, env)
    rows, limit = [], verification.timeout(ws.config)
    t = verification.TEXT[ws.lang]
    for kind, what in checks:
        if kind == 'deploy':
            try:
                verdict, detail = verification.deploy_run(name, what, sha, branch)
            except RuntimeError as error:
                verdict, detail = 'FAIL', f'gh: {error}'
            if verdict == 'WAIT':  # the deploy is under way: later checks would see the old version
                ws.journal(f'{wp}: verify on {env} waits for the deploy run ({detail})', wp=wp,
                           evidence='orch.py verify')
                print(f'verify {wp} --env {env}: WAIT at {sha[:10]}: {detail}; status stays {r["status"]}, '
                      'no defect; run verify again when the run has finished', file=sys.stderr)
                return 2
            rows.append({'kind': t['deploy'], 'target': what, 'exit': '—', 'output': [detail], 'verdict': verdict,
                         'deploy': True})
        elif kind == 'version':
            vurl, pattern = verification.version_source(module, env)
            verdict, detail = verification.served_version(vurl, pattern, sha, args.expect_version)
            rows.append({'kind': t['version'], 'target': vurl, 'exit': '—', 'output': [redact(detail)],
                         'verdict': verdict})
        else:
            verdict, code, output = verification.run_command(
                what, repo.local, verification.command_env(env, sha, wp, url), limit, redact)
            rows.append({'kind': t['command'], 'target': what, 'exit': code, 'output': output, 'verdict': verdict})
    failed = [x for x in rows if x['verdict'] != 'PASS']
    verdict = 'FAIL' if failed else 'PASS'
    date = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%d')
    with state_io.transaction(ws.root):
        if runtime_commands.state_version(ws) != state_version:
            raise OrchError("program state changed during external checks; retry from current files")
        reports = ws.root / 'reports'
        stem = f'verify-{wp}-{env}-{date}'
        path = reports / f'{stem}.md'
        n = 2
        while path.exists():
            path = reports / f'{stem}-{n}.md'
            n += 1
        rel = str(path.relative_to(ws.root))
        summary = (t['passed'].format(n=len(rows)) if not failed else t['failed'].format(
            n=len(failed), total=len(rows), items=', '.join(f'{x["kind"]} `{x["target"]}`' for x in failed)))
        note = '' if env == 'test' or r['status'] in ('VERIFIED_TEST', 'PROD', 'DONE') else \
            t['no_vtest'].format(status=r['status'])
        template = (TEMPLATES / ws.lang / 'verify-report.md').read_text(encoding='utf-8')
        safe_edit.create(path, fill(template, {
            'WP': wp, 'ENV': env, 'SHA': sha, 'DATE': today(), 'VERDICT': verdict, 'SUMMARY': summary + note,
            'BRANCH': branch, 'BASE_URL': url or '—', 'STATUS': r['status'], 'ROWS': verification.table(rows, ws.lang)}))
        items = acceptance.criteria(ws.wp_path(r['wp']).read_text(encoding='utf-8'))
        safe_edit.replace_once(path, path.read_text(encoding='utf-8'),
                               path.read_text(encoding='utf-8') + '\n' + acceptance.live_table(items))
        acceptance.record(ws.root, path, wp, env, sha, verdict, items, rows)
        if not failed:
            if r['status'] in verification.LATER[env]:
                ws.journal(f'{wp}: verified on {env} at {sha[:10]} (status {r["status"]} kept)', wp=wp, evidence=rel)
            else:
                cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status', text='VERIFYING', quiet=True,
                                           evidence=f'automatic verify --env {env} {sha[:10]}: {rel}'))
            print(f'verify {wp} --env {env}: automatic PASS at {sha[:10]} ({summary}); status '
                  f'{r["status"] if r["status"] in verification.LATER[env] else "VERIFYING"}')
            print(f'report: {path}')
            print('next: the live scenario of the package (verify mode), recorded in the report\'s "Live scenario" section')
            return 0
        bug = write_bug(ws, wp, module, env, sha, rel, failed)
        ws.journal(f'{wp}: verification on {env} failed at {sha[:10]}: {summary}', wp=wp, evidence=f'{rel}; {bug}')
        owner = None
        deploy_failed = [x for x in failed if x.get('deploy')]
        if deploy_failed:
            owner = (f'{wp}: no successful deploy run on {env} for {sha[:10]} ({deploy_failed[0]["output"][0]}); a deploy '
                     f'or a re-run needs your rights ; expected: the run succeeds, then orch.py verify {wp} --env {env}')
            if not any(item['text'].startswith(f'{wp}: no successful deploy run on {env}') for item in open_owner_items(ws)):
                cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='R', text=owner, where=rel,
                                             quiet=True))
        print(f'verify {wp} --env {env}: FAIL at {sha[:10]} ({summary}); status stays {r["status"]}', file=sys.stderr)
        print(f'report: {path}', file=sys.stderr)
        print(f'defect: {ws.root / bug}', file=sys.stderr)
        if owner:
            print(f'owner item: {owner}', file=sys.stderr)
        return 1


def cmd_verify(args):
    if getattr(args, 'final_wp', None):
        if args.wp != 'finalize':
            raise OrchError('use verify finalize <WP>')
        args.wp = args.final_wp
        result = finalize_verify(args)
    else:
        result = _cmd_verify(args)
    # Automatic Claude release planning fetches Git after the state commit.
    if result == 0 and not args.list and not args.dry_run and args.env == 'test':
        ws = Workspace(find_workspace(args.workspace))
        if ws.wp_rows().get(args.wp, {}).get('status') == 'VERIFIED_TEST' and release_policy(ws) == 'per_package':
            try:
                for sheet in release_plan(ws, only=[args.wp]):
                    print(f'release sheet: {sheet}')
            except OrchError as error:
                print(f'note: no release sheet: {error}')
    return result


def verify_list(ws):
    """Packages waiting for verification: merged or on the stand without VERIFIED_TEST, and verified on test."""
    rows = ws.wp_rows()
    found = False
    for wp, r in rows.items():
        if r['status'] in ('MERGED', 'TEST-APPLIED', 'DEPLOYED_TEST', 'VERIFYING'):
            env = 'test'
        elif r['status'] == 'VERIFIED_TEST':
            env = 'prod'
        else:
            continue
        try:
            _, module, _ = wp_context(ws, wp)
        except OrchError:
            continue
        found = True
        hint = f'orch.py verify {wp} --env {env}'
        if env == 'prod':
            hint += ' (after the release: orch.py release --plan)'
        if not verify_plan(ws, module, env):
            hint += f' - configure verify_{env}, version_url or deploy_workflows first'
        print(f'{wp} ({r["status"]}): {hint}')
    if not found:
        print('verify: no package waits for verification')
    return 0


REPORT_ID = re.compile(r'PLUGIN-BUG-(\d+)\.md$')


def plugin_bugs(ws):
    """{id: path} of the workspace's plugin defect records, in number order."""
    found = {}
    for path in (ws.root / 'bugs').glob('PLUGIN-BUG-*.md'):
        match = REPORT_ID.search(path.name)
        if match:
            found[int(match.group(1))] = path
    return {f'PLUGIN-BUG-{n}': found[n] for n in sorted(found)}


def record_field(text, label):
    match = re.search(r'^\| ' + re.escape(label) + r' \| (.*?) \|$', text, re.M)
    return match.group(1).strip() if match else None


def report_policy(ws):
    """(auto, problem): bug_reports auto needs a recorded owner decision (bug_reports_decision: D-n)."""
    mode = ws.config.get('bug_reports') or 'confirm'
    if mode != 'auto':
        return False, None
    decision = str(ws.config.get('bug_reports_decision') or '')
    if not re.fullmatch(r'D-\d+', decision):
        return False, 'bug_reports: auto needs bug_reports_decision: D-n (the owner\'s recorded decision)'
    try:
        ids = [plain_id(r['id']) for r in ws.table(ws.decisions, 'decisions')[2]]
    except (OrchError, FileNotFoundError):
        ids = []
    if decision not in ids:
        return False, f'bug_reports_decision {decision} is not in decisions.md'
    return True, None


def report_context(ws):
    repos, modules, _ = ws.streams()
    names = plugin_report.private_names(ws.config, repos, modules, ws.root, ws.git_top)
    terms = plugin_report.load_terms(ws.root, ws.git_top, *{m.repo.local for m in modules.values()})
    return repos, modules, names, terms


def cmd_report(args):
    ws = Workspace(find_workspace(args.workspace))
    if args.status:
        return report_status(ws)
    repos, modules, names, terms = report_context(ws)
    if args.security:
        print('A security problem is never a public Issue: report it privately as SECURITY.md says '
              f'(https://github.com/{plugin_report.REPOSITORY}/security/advisories/new). Nothing was written.')
        return 0
    if args.apply:
        return report_apply(ws, args, names, terms)
    return report_check(ws, args, repos, modules, names, terms)


def report_check(ws, args, repos, modules, names, terms):
    facts = plugin_report.environment_facts(SKILL_DIR, ws.config)
    if args.log:
        problem = plugin_report.log_problem(Path(args.log).expanduser())
        if problem:
            raise OrchError(f'--log refused: {problem}; copy only the failing command\'s output into a file')
        lines = Path(args.log).expanduser().read_text(encoding='utf-8', errors='replace').splitlines()
    else:
        lines = [f'{r["date"]} {r["wp"]} {r["event"]}' for r in ws.table(ws.status, 'journal')[2][:10]]
    lines = lines[:plugin_report.OUTPUT_LINES]

    def clean(text):
        return plugin_report.anonymize(text, names, terms, SECRET_PATTERNS)

    output = plugin_report.anonymize('\n'.join(lines), names, terms, SECRET_PATTERNS, strict=True) or '—'
    # The journal is context, not the error: without --log the fingerprint comes from the title.
    error = plugin_report.first_error_line(output.split('\n')) if args.log else ''
    title = clean(' '.join((args.title or error or 'plugin defect').split()))[:100]
    fp = plugin_report.fingerprint(facts['plugin'], facts['version'], error or title)
    expected_actual = clean(args.expected_actual or 'Expected: as the mode documentation says. Actual: the output above.')
    workaround = clean(args.workaround or 'none found yet')
    existing = plugin_bugs(ws)
    with state_io.transaction(ws.root):
        number = runtime_commands.allocate(ws, 'PLUGIN-BUG', max([int(i.split('-')[-1]) for i in existing], default=0) + 1)
        rid = f'PLUGIN-BUG-{number}'
        issue_rel = f'bugs/{rid}.issue.md'
        values = {'ID': rid, 'TITLE': title, 'DATE': today(), 'PLUGIN': facts['plugin'], 'VERSION': facts['version'],
                  'CLAUDE': clean(facts['claude']), 'OS': clean(facts['os']), 'PYTHON': clean(facts['python']), 'SHELL': clean(facts['shell']),
                  'SHAPE': clean(plugin_report.workspace_shape(ws.config, repos, modules)), 'FINGERPRINT': clean(fp),
                  'COMMAND': plugin_report.anonymize(args.command or '—', names, terms, SECRET_PATTERNS, strict=True), 'OUTPUT': output, 'EXPECTED_ACTUAL': expected_actual,
                  'WORKAROUND': workaround, 'ISSUE_FILE': issue_rel}
        record = fill((TEMPLATES / ws.lang / 'plugin-bug.md').read_text(encoding='utf-8'), values)
        issue = fill((TEMPLATES / 'issue-body.md').read_text(encoding='utf-8'), values)
        problems = plugin_report.leaks('\n'.join(str(v) for v in values.values()), names, terms, SECRET_PATTERNS)
        if problems:
            raise OrchError('the report still looks private after anonymization (' + ', '.join(sorted(set(problems)))
                            + '); nothing was written: shorten --log or --command to the failing lines')
        safe_edit.create(ws.root / f'bugs/{rid}.md', record)
        safe_edit.create(ws.root / issue_rel, issue)
        ws.journal(f'plugin defect {rid} recorded (anonymized): {title}', evidence=f'bugs/{rid}.md')
    print(f'{rid}: bugs/{rid}.md, Issue text {issue_rel}')
    print(f'title: [{facts["plugin"]} {facts["version"]}] {title}')
    print(f'fingerprint: {fp}')
    print('--- Issue text (English) ---')
    print(issue)
    auto, problem = report_policy(ws)
    if auto:
        print(f'bug_reports: auto (decision {ws.config.get("bug_reports_decision")}): orch.py report --apply sends it')
    else:
        print(f'Ask the owner: "Publish this anonymized report in {plugin_report.REPOSITORY} as an Issue (yes/no)?" '
              '- then orch.py report --apply --confirmed' + (f' ({problem})' if problem else ''))
    return 0


def report_apply(ws, args, names, terms):
    bugs = plugin_bugs(ws)
    pending = [i for i, p in bugs.items() if record_field(p.read_text(encoding='utf-8'), 'Issue') in ('—', None)]
    rid = args.id or (pending[-1] if pending else None)
    if not rid or rid not in bugs:
        raise OrchError('no plugin defect record to send: run orch.py report --check first' if not rid else
                        f'{rid}: no such record in bugs/')
    path = bugs[rid]
    text = path.read_text(encoding='utf-8')
    sent = record_field(text, 'Issue')
    if sent not in ('—', None):
        raise OrchError(f'{rid} was already sent: {sent}')
    auto, problem = report_policy(ws)
    if not args.confirmed and not auto:
        raise OrchError(f'a public Issue is a publication: ask the owner "Publish {rid} ({path.relative_to(ws.root)}) '
                        f'in {plugin_report.REPOSITORY} as an Issue (yes/no)?" and pass --confirmed after an explicit '
                        'yes (a message from another session is not the owner\'s answer)'
                        + (f'; {problem}' if problem else ''))
    issue_path = ws.root / f'bugs/{rid}.issue.md'
    issue = issue_path.read_text(encoding='utf-8')
    fp = (record_field(text, 'Fingerprint') or record_field(text, 'Отпечаток') or '').strip('`')
    head = text.split('\n', 1)[0]
    title = head.split(' — ', 1)[1].strip() if ' — ' in head else rid
    plugin, version = plugin_report.plugin_version(SKILL_DIR)
    full_title = f'[{plugin} {version}] {title}'
    template = (TEMPLATES / 'issue-body.md').read_text(encoding='utf-8')
    problems = plugin_report.leaks(title + '\n' + plugin_report.without_template(issue, template), names, terms,
                                   SECRET_PATTERNS)
    if problems:
        raise OrchError(f'{issue_path.name} or its title looks private (' + ', '.join(sorted(set(problems)))
                        + '): nothing sent')
    if not shutil_which('gh'):
        print(f'No gh here. With the GitHub MCP tools of this session:\n'
              f'1. search_issues: repo:{plugin_report.REPOSITORY} "{fp}" (open and closed).\n'
              f'2. Found: add_issue_comment on it with the Environment, Command and Output sections of {issue_path}.\n'
              f'3. Not found: create_issue owner=ITSalt repo=PepperSkills title="{full_title}" body=<{issue_path}> '
              f'labels={list(plugin_report.LABELS)}.\n'
              f'4. Record the URL: orch.py journal "{rid} sent: <url>" and edit the Issue row of {path.name}.\n'
              f'Without GitHub tools: give the owner the title and {issue_path} to post by hand at '
              f'https://github.com/{plugin_report.REPOSITORY}/issues/new.')
        return 0
    try:
        duplicates = plugin_report.find_duplicates(fp)
        if duplicates:
            dup = duplicates[0]
            env = issue.split('### Fingerprint', 1)[0]
            comment = ws.root / f'bugs/{rid}.comment.md'
            comment.write_text(f'Same defect seen in another program ({rid}, anonymized).\n\n' + env.strip() + '\n',
                               encoding='utf-8')  # regenerated on every attempt; removed when gh fails
            try:
                url = plugin_report.comment_issue(dup['number'], comment)
            except plugin_report.ReportError:
                comment.unlink()
                raise
            what, missing = (f'comment on #{dup["number"]} ({str(dup.get("state", "?")).lower()}, '
                             f'{dup.get("url", "")})'), False
        else:
            url, missing = plugin_report.create_issue(full_title, issue_path)
            what = 'new Issue'
    except plugin_report.ReportError as error:
        raise OrchError(f'gh failed: {error}; nothing recorded')
    safe_edit.replace_once(path, '| Issue | — |', f'| Issue | {cell(url)} |')
    ws.journal(f'{rid} sent to {plugin_report.REPOSITORY}: {what}', evidence=url)
    if not ws.closed:  # A closed program takes no new owner items; the record and the journal line are enough (#77).
        cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='R', where=str(path.relative_to(ws.root)),
                                     quiet=True, text=f'FYI, no action needed: plugin defect {rid} reported ({what}): {url} ; '
                                                      'close this item when read'))
    print(f'{rid}: {what}: {url}')
    if missing:
        print(f'note: labels from-agent/needs-triage are missing in {plugin_report.REPOSITORY}; the maintainer creates '
              'them: gh label create from-agent --repo ITSalt/PepperSkills && gh label create needs-triage '
              '--repo ITSalt/PepperSkills')
    return 0


def report_status(ws):
    """Plugin defects of this program with their Issues, and one line when a newer plugin version exists."""
    bugs = plugin_bugs(ws)
    for rid, path in bugs.items():
        issue = record_field(path.read_text(encoding='utf-8'), 'Issue')
        print(f'{rid}: {"Issue " + issue if issue not in ("—", None) else "not sent (orch.py report --apply)"}')
    if not bugs:
        print('report: no plugin defects recorded')
    if shutil_which('gh'):
        plugin, installed = plugin_report.plugin_version(SKILL_DIR)
        try:
            latest = plugin_report.latest_version()
        except (plugin_report.ReportError, ValueError):
            latest = ''
        if latest and plugin_report.version_key(latest) > plugin_report.version_key(installed):
            print(f'update available: {plugin} {installed} -> {latest} '
                  '(claude plugin update pepper-orchestrator@pepperskills)')
    return 0


def setup_text(ws, decision):
    """The text of a decision that records the settings confirmed at init, else None. It grants what it says only."""
    try:
        text = next((r['text'] for r in ws.table(ws.decisions, 'decisions')[2] if plain_id(r['id']) == decision), '')
    except (OrchError, FileNotFoundError):
        return None
    # Only the settings: the owner's own words after them may quote anything.
    return text[len('Program settings: '):].split('. The owner answered: "', 1)[0] if text.startswith('Program settings: ') else None


def setup_denies(ws, decision, level):
    text = setup_text(ws, decision)
    return text is not None and f'delivery: {level}: orchestrator' not in text.split('; ')


def decision_ids(ws):
    try:
        return [plain_id(r['id']) for r in ws.table(ws.decisions, 'decisions')[2]]
    except (OrchError, FileNotFoundError):
        return []


def accepted_revision(ws, wp):
    """(sha, report) recorded by orch.py accept for wp (the newest), or (None, None)."""
    for r in ws.table(ws.status, 'journal')[2]:
        if plain_id(r['wp']) != wp:
            continue
        match = re.search(r'accepted at ([0-9a-f]{7,40})', r['event'])
        if match:
            report = re.search(r'report (\S+)', r['evidence'])
            return match.group(1), (report.group(1) if report else None)
    return None, None


def coordinator_acceptance_policy(ws, wp, meta):
    """The owner's policy for acceptance by the coordinator (0.21.0): which package classes, by which D-n."""
    policy = ws.config.get('coordinator_acceptance') or {}
    classes = streams.as_list(policy.get('classes'))
    if not classes or not policy.get('decision'):
        raise OrchError('coordinator acceptance needs coordinator_acceptance: {decision: D-n, classes: [...]} in '
                        'orch.yaml, written after the owner\'s decision')
    if policy['decision'] not in decision_ids(ws):
        raise OrchError(f'coordinator_acceptance.decision {policy["decision"]} is not in decisions.md')
    if meta.get('class') not in classes:
        raise OrchError(f'{wp}: class {meta.get("class") or "—"} is not accepted by the coordinator '
                        f'(allowed: {", ".join(classes)}); run an independent review')
    suites = policy.get('suites') if isinstance(policy.get('suites'), dict) else {}
    return {'decision': policy['decision'], 'classes': classes, 'suites': suites}


def required_suites(policy, files):
    """Checklist of the suites the path map requires for the changed files."""
    lines = []
    for pattern, suites in policy['suites'].items():
        touched = [f for f in files if streams.matches_any(f, [pattern])]
        for suite in streams.as_list(suites) if touched else []:
            lines.append(f'- [ ] `{suite}` (paths `{pattern}`: {", ".join(touched[:3])})')
    return '\n'.join(lines) or '- none required by the path map'


def report_problems(ws, wp, text, rel, meta):
    """accept refuses a report that is not filled (0.21.0): template placeholders, a missing reference
    comparison, a coordinator acceptance outside the owner's policy or without its evidence."""
    left = unfilled(text)
    if left:
        raise OrchError(f'{rel} is not filled: ' + '; '.join(line[:80] for line in left[:5])
                        + ' - write each section (orch.py review-finish copies the reviewer\'s report) and accept again')
    if ws.config.get('reference_ui') and not text.startswith(ACCEPTANCE_TITLES):
        if not any(report_section(text, heading) for heading in REFERENCE_HEADINGS):
            raise OrchError(f'{rel}: reference_ui is set: the report needs the "Reference / ours" section with pairs')
    if text.startswith(ACCEPTANCE_TITLES):
        coordinator_acceptance_policy(ws, wp, meta)
        commands = report_section(text, '## Commands (exit codes)') or report_section(text, '## Команды (коды выхода)') or ''
        if not re.search(r'(?i)(exit|код выхода)\s*(code)?\s*[:=]?\s*\d+', commands):
            raise OrchError(f'{rel}: coordinator acceptance lists no command with its exit code')
        if re.search(r'(?m)^- \[ \] ', text):
            raise OrchError(f'{rel}: a required suite is not marked run (- [x])')


def pr_head(ws, module, r, meta):
    """(full head SHA, source) of the package's PR, or (None, None) when it cannot be established."""
    url, origin = pr_url(r['pr'], module.repo), streams.origin_name(module.repo)
    if url and origin and shutil.which('gh'):
        try:
            head = (delivery.pr_facts(origin, url) or {}).get('headRefOid')
            if head:
                return head, 'PR'
        except Exception:  # noqa: BLE001 - fall back to the pushed branch
            pass
    branch = meta.get('branch')
    if branch and streams.ref_exists(module.repo.local, f'origin/{branch}'):
        return streams.git(module.repo.local, 'rev-parse', f'origin/{branch}').stdout.strip(), f'origin/{branch}'
    return None, None


FINDING_HEADINGS = {  # written by review-finish from the rated findings, in every template version
    'previous': ('## Previous findings', '## Прошлые находки'),
    'fix': ('## REVISE items (blockers)', '## Пункты REVISE (блокеры)', '## Findings to fix', '## Исправить сейчас'),
    'skip': ('### Not required', '### Не требуется'),
    'legacy': ('## Non-blockers (backlog)', '## Не блокеры (backlog)'),
}


def set_section(text, heading, body):
    return re.sub(r'(?ms)^(' + re.escape(heading) + r'[ \t]*\n)(.*?)(?=^#{1,3} |\Z)',
                  lambda m: m.group(1) + '\n' + body + '\n\n', text, count=1)


def cmd_review_finish(args):
    """Close a review round from the reviewer's result: it belongs to this package, round and full SHA, the SHA
    is the current PR head, every finding is rated. The review policy, not the reviewer, decides between
    REVISE, the backlog and a question to the owner (0.23.0). accept stays a separate step."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('review-finish')
    r, module, meta = wp_context(ws, args.wp)
    wp = args.wp
    if r['status'] != 'REVIEW':
        raise OrchError(f'{wp} is {r["status"]}: review-finish closes a round in REVIEW')
    if not SHA40.fullmatch(args.sha or ''):
        raise OrchError('review-finish requires --sha <full 40-character SHA> of the reviewed head')
    sha = resolve_commit(module.repo, args.sha)
    head, source = pr_head(ws, module, r, meta)
    if head is None:
        raise OrchError(f'{wp}: cannot establish the PR head (no PR with gh, no origin/<branch>)')
    if head != sha:
        raise OrchError(f'{wp}: the reviewed SHA {sha[:10]} is not the head of {source} ({head[:10]}); '
                        f'review the new head: review-start {wp} --since {sha[:10]}')
    entry = review_policy.entry_of(ws, wp)
    now = review_policy.current_round(entry)
    if now is None:
        raise OrchError(f'{wp}: no open review round: orch.py review-start {wp}')
    number = now['number']
    if args.round is not None and args.round != number:
        raise OrchError(f'{wp}: the open round is {number}, not {args.round}')
    if not now['sha'] or not sha.startswith(now['sha']):
        raise OrchError(f'{wp}: round {number} was started for {now["sha"][:10]}; run review-start for {sha[:10]}')
    result = Path(args.from_file)
    if not result.is_file():
        raise OrchError(f'{args.from_file}: no such result file')
    verdict_text = result.read_text(encoding='utf-8', errors='replace').strip()
    lines = [line for line in verdict_text.splitlines() if line.strip()]
    found = re.match(r'[\s*`#>-]*(ACCEPTED|REVISE)\b[\s*`:.\-—]*(.*)', lines[0] if lines else '')
    if not found:
        raise OrchError(f'{args.from_file}: the first line must be ACCEPTED or REVISE')
    advice, why = found.group(1), found.group(2).strip(' *`') or (lines[1].strip() if len(lines) > 1 else '')
    why = why if why and not why.startswith(('```', '#', '|')) else (
        'see the reviewer report' if ws.lang == 'en' else 'см. отчёт рецензента')
    report = ws.root / (args.report or now['report'])
    if not report.is_file():
        raise OrchError(f'{workspace_rel(ws, report)}: no such report')
    rel = workspace_rel(ws, report)
    text = report.read_text(encoding='utf-8')
    if f'`{sha[:10]}`' not in text.split('\n', 1)[0]:
        raise OrchError(f'{rel} was written for another revision; run review-start for {sha[:10]}')
    file = wp_file(ws, wp)
    criteria = [cid for cid, _ in acceptance.criteria_ids(file.read_text(encoding='utf-8'))] if file and file.is_file() else []
    policy = review_policy.policy(ws.config)
    bad = review_policy.problems(ws)
    if bad:
        raise OrchError('; '.join(bad))
    findings = review_policy.merge_findings(entry, review_policy.parse_findings(verdict_text), number, criteria, verdict_text)
    review_policy.reclassify(findings, args.reclassify, args.reason, number)
    count, top = review_policy.position(entry, policy)
    verdict, groups = review_policy.settle(findings, policy, number, count, top)
    deviations = [d.strip() for d in re.findall(r'(?im)^\s*[-*]?\s*deviation:\s*(.+)$', verdict_text)]
    with state_io.transaction(ws.root):
        data = review_policy.load(ws)
        if review_policy.entry_of(ws, wp, data) != entry or ws.wp_rows()[wp]['status'] != 'REVIEW':
            raise OrchError(f'{wp}: the review state changed; run review-finish again')
        entry['findings'] = findings
        asked = groups['ask'] + (groups['limit'] if policy['on_limit'] == 'ask' else [])
        rows = review_policy.add_rows(ws, wp, entry, [f for f in groups['defer'] if f not in groups['limit']], 'policy')
        left = review_policy.add_rows(ws, wp, entry, [f for f in groups['defer'] if f in groups['limit']],
                                      f'round limit {top}')
        for finding in findings.values():
            if finding.get('closed_round') == number and finding.get('backlog'):
                review_policy.set_row(ws, finding['backlog'], status='done' if finding['status'] == 'fixed' else 'rejected',
                                      note=f'{finding["status"]} in review round {number} of {wp}')
        now.update(state='finished', verdict=verdict, reviewer=advice, finished_at=int(time.time()),
                   findings=[fid for fid, f in findings.items() if f['round'] == number or f.get('closed_round') == number])
        data[wp] = entry
        review_policy.save(ws, data)
        word = verdict  # ASK: nothing is accepted until the owner answers.
        note = [f'{why.rstrip(".")}', f'review {count} of {top}']
        note += [f'to fix: {", ".join(groups["fix"])}'] if verdict == 'REVISE' else []
        note += [f'waits for the owner: {", ".join(asked)}'] if verdict == 'ASK' else []
        note += [f'to the backlog: {", ".join(rows + left)}'] if rows or left else []
        note += [f'the reviewer advised {advice}'] if verdict != 'ASK' and advice != word else []
        text = re.sub(r'(?m)^\*\*(Decision|Решение): `<ACCEPTED \| REVISE> ' + re.escape(wp) + r'`\*\* — <[^>\n]*>\..*$',
                      lambda m: f'**{m.group(1)}: `{word} {wp}`** — {"; ".join(note)}.', text, count=1)
        previous, fix, skip = review_policy.sections(entry, verdict, groups, number, ws.lang)
        none = 'нет' if ws.lang == 'ru' else 'none'
        written = {'previous': previous, 'fix': fix, 'skip': skip, 'legacy': f'{none}; {review_policy.BACKLOG}'}
        ours = {h: written[key] for key, headings in FINDING_HEADINGS.items() for h in headings}
        # The reviewer's sections with the same headings replace the template placeholders.
        placeholders = template_placeholders()
        for heading in re.findall(r'(?m)^(#{2,3} .+?)[ \t]*$', text.split(VERBATIM_HEADINGS[0])[0].split(VERBATIM_HEADINGS[1])[0]):
            body, given = report_section(text, heading), reviewer_section(verdict_text, heading)
            if heading in ours:
                text = set_section(text, heading, ours[heading])
            elif given and body is not None and (not body or body.splitlines()[0].strip() in placeholders or unfilled(body)):
                text = set_section(text, heading, given)
            elif heading in ('## Owner questions', '## Вопросы владельцу') and body and unfilled(body):
                text = set_section(text, heading, none)
        for heading in VERBATIM_HEADINGS:
            if heading in text:
                text = text.split(heading, 1)[0] + heading + '\n\n' + verdict_text + '\n'
        runtime_commands.save(report, text)
        items = [owner_item(ws, f'{wp}: reference deviation: {d}', rel,
                            dedup=f'{wp}: reference deviation: {d[:40]}') for d in deviations
                 if ws.config.get('reference_ui')]
        foreign = review_policy.report_foreign(ws, wp, entry, groups['defer'], rel)
        ws.journal(f'{wp}: review round {number} finished {verdict} at {sha[:10]}', wp=wp,
                   evidence=f'{rel}; result {result.name}')
        revision = question = None
        if verdict == 'REVISE':
            revision = review_policy.write_revision(ws, wp, entry, groups['fix'], number, count, top, sha)
            cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status', text='REVISE', quiet=True,
                                       evidence=f'{sha[:10]}; {rel}', internal=True))
        elif verdict == 'ASK':
            question = review_policy.ask_owner(ws, wp, entry, asked, number, bool(groups['limit']) and
                                               policy['on_limit'] == 'ask', rel)
    print(f'{wp}: round {number} {verdict} at {sha[:10]} (review {count} of {top}, report {rel})')
    if advice != ('REVISE' if verdict == 'REVISE' else 'ACCEPTED'):
        print(f'the reviewer advised {advice}; the review policy decides by the ratings')
    if rows:
        print(f'to {review_policy.BACKLOG}: {", ".join(rows)}')
    if left:
        print(f'round limit {top}: left findings to {review_policy.BACKLOG}: {", ".join(left)}'
              + ('; critical and high ones block production until fixed (gate P3)' if any(
                  findings[f]['severity'] in review_policy.ALWAYS for f in groups['limit']) else ''))
    for item in items:
        print(f'owner item {item}: reference deviation')
    for item in foreign:
        print(f'owner item {item}: critical or high defect outside the package')
    empty = unfilled(text)
    if empty:
        print('still to fill before accept: ' + '; '.join(line[:60] for line in empty[:5]))
    if verdict == 'ACCEPTED':
        print(f'next: orch.py accept {wp} {sha} --report {rel}')
    elif verdict == 'ASK':
        print(f'next: ask the owner {question}, then orch.py review-decide {wp} --fix <F-n,...> | --defer --decision D-n')
    else:
        print(f'next: send {revision} to the session (autonomy launch --wp {wp} --revision-file {revision} ... '
              'or the module session)')
    return 0


def criteria_snapshot(ws, wp):
    """Freeze the named acceptance criteria of a package when it is dispatched (0.21.0)."""
    path = wp_file(ws, wp)
    if not path or not path.is_file():
        return
    items = [(cid, body) for cid, body in acceptance.criteria_ids(path.read_text(encoding='utf-8'))
             if cid.startswith('AC-')]
    store = ws.root / 'orchestration' / 'criteria.json'
    data = json.loads(store.read_text(encoding='utf-8')) if store.is_file() else {}
    if not items or wp in data:
        return
    data[wp] = {cid: acceptance.digest(body) for cid, body in items}
    store.parent.mkdir(parents=True, exist_ok=True)
    runtime_commands.save(store, json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True) + '\n')


def criteria_errors(ws):
    """A frozen criterion changed or removed without a decision that names it ("WP-X AC-n")."""
    store = ws.root / 'orchestration' / 'criteria.json'
    if not store.is_file():
        return []
    try:
        data = json.loads(store.read_text(encoding='utf-8'))
    except ValueError:
        return ['orchestration/criteria.json: not valid JSON']
    decisions = ws.decisions.read_text(encoding='utf-8') if ws.decisions.is_file() else ''
    errors = []
    for wp, frozen in sorted(data.items()):
        path = wp_file(ws, wp)
        if not path or not path.is_file():
            continue
        current = dict(acceptance.criteria_ids(path.read_text(encoding='utf-8')))
        for cid, value in sorted(frozen.items()):
            if cid in current and acceptance.digest(current[cid]) == value or f'{wp} {cid}' in decisions:
                continue
            errors.append(f'{wp}: acceptance criterion {cid} was {"changed" if cid in current else "removed"} after '
                          f'dispatch; only a decision naming "{wp} {cid}" may narrow or remove it '
                          f'(orch.py decide D "{wp} {cid}: ...")')
    return errors


def cmd_scope(args):
    """scope add WP PATH --decision D-n (0.21.0): widen a package's allowed paths by an owner decision,
    after checking the active packages that already cover the path."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('scope')
    r, module, meta = wp_context(ws, args.wp)
    if is_terminal(r['status']):
        raise OrchError(f'{args.wp} is {r["status"]}: its scope is closed')
    if not args.decision or args.decision not in decision_ids(ws):
        raise OrchError('scope add needs --decision D-n recorded in decisions.md')
    path = args.path.strip().strip('`')
    if streams.matches_any(path, meta['paths']) and path in meta['paths']:
        raise OrchError(f'{path} is already in the allowed paths of {args.wp}')
    others = []
    for wp, row in ws.wp_rows().items():
        if wp == args.wp or is_terminal(row['status']) or row['status'] == 'DRAFT' or row['module'] != r['module']:
            continue
        _, _, their = wp_context(ws, wp)
        if any(streams.patterns_overlap(path, p) for p in their['paths']):
            others.append(wp)
    shared = streams.matches_any(path, module.repo.shared_paths)
    if others and not shared:
        raise OrchError(f'{path} overlaps the paths of active packages {", ".join(others)}: declare it a shared path '
                        'in orch.yaml (then lock it), or wait for them')
    file = wp_file(ws, args.wp)
    text = file.read_text(encoding='utf-8')
    label = next((l for l in streams.WP_LABELS['paths'] if re.search(r'(?m)^\| ' + re.escape(l) + r' \|', text)), None)
    if label is None:
        raise OrchError(f'{args.wp}: no "Allowed paths" row in the header')
    text = re.sub(r'(?m)^(\| ' + re.escape(label) + r' \|)(.*?)\|[ \t]*$',
                  lambda m: f'{m.group(1)}{m.group(2).rstrip()}, `{path}` |', text, count=1)
    runtime_commands.save(file, text)
    ws.journal(f'{args.wp}: scope add {path}' + (f' (overlaps {", ".join(others)})' if others else ''), wp=args.wp,
               evidence=args.decision)
    print(f'{args.wp}: allowed paths + `{path}` by {args.decision}')
    if shared:
        print(f'{path} is a shared path: declare it in "Shared paths touched" and take the lock before editing: '
              f'orch.py lock acquire {path} --wp {args.wp}')
    return 0


def cmd_answer(args):
    """answer WP --decision D-n (0.21.0): the coordinator's answer to an executor question, as a file the
    same session continues from; the question stays recorded with the decision."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('answer')
    r, module, meta = wp_context(ws, args.wp)
    if not args.decision or args.decision not in decision_ids(ws):
        raise OrchError('answer needs --decision D-n recorded in decisions.md (orch.py decide D "...")')
    decision = next((row for row in ws.table(ws.decisions, 'decisions')[2] if plain_id(row['id']) == args.decision), {})
    question, run = None, None
    if (ws.root / 'orchestration' / 'sessions.json').is_file():
        import autonomy
        run = autonomy.registry(ws)[1]['launches'].get(args.wp)
        if run and run.get('origin') == 'external' and run.get('state') == 'started':
            try:
                result = autonomy.external_result(run)
            except autonomy.AutonomyError:
                result = None
            if result and result.get('verdict') == 'QUESTION':
                question = result.get('text', '').strip()
    reports = ws.root / 'reports'
    number = len(list(reports.glob(f'{args.wp.lower()}-answer-r*.md'))) + 1
    path = reports / f'{args.wp.lower()}-answer-r{number}.md'
    body = [f'# Answer — {args.wp} ({number}) — {today()}', '',
            '## Question', '', question or '—', '',
            f'## Decision {args.decision}', '', ' '.join(v for k, v in decision.items() if k not in ('id',)).strip() or '—',
            '']
    if args.text:
        body += ['## Answer', '', args.text.strip(), '']
    body += ['Continue the package with this answer in the same session. At a further fork choose what is closest to '
             'the reference or the package, record it as an assumption (A-n in your report) and go on.', '']
    safe_edit.create(path, '\n'.join(body))
    rel = path.relative_to(ws.root).as_posix()
    ws.journal(f'{args.wp}: answered by {args.decision}', wp=args.wp, evidence=rel)
    print(f'{args.wp}: answer {rel}')
    if question is not None:
        # The launch accepts this answer for exactly this result of the run (#73).
        with state_io.transaction(ws.root):
            _, data = autonomy.registry(ws)
            data['handled'][run['request_id']] = {'digest': result['digest'], 'status': r['status'], 'answer': rel,
                                                  'answer_digest': acceptance.digest(path.read_text(encoding='utf-8').strip()),
                                                  'evidence': f'answered in {rel}', 'at': time.time(), 'wp': args.wp}
            autonomy.persist(ws, data)
        print(f'next: orch.py autonomy launch --wp {args.wp} --revision-file {rel} --coordinator <id> --generation <g> '
              f'--cli {run.get("client") or run.get("cli")} --model {run.get("model")} '
              f'--effort {run.get("effort") or "high"} --reason "answer {args.decision}"')
    else:
        print('next: send this file to the module session (it continues the same thread)')
    return 0


def cmd_ledger(args):
    """ledger apply --repo R --worktree DIR --wp WP (0.21.0): merge the per-package fragments into the
    shared ledgers in one commit, under the locks of the ledger paths held by WP. No push."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('ledger')
    repo = repos_by_id(ws).get(args.repo)
    if repo is None or not repo.ledger_paths:
        raise OrchError(f'{args.repo}: no repository with ledger_paths in orch.yaml')
    tree = Path(args.worktree).resolve()
    common = [Path(streams.git(d, 'rev-parse', '--path-format=absolute', '--git-common-dir').stdout.strip()).resolve()
              for d in (tree, repo.local)]
    if common[0] != common[1]:
        raise OrchError(f'{tree} is not a worktree of {repo.id}')
    if streams.git(tree, 'status', '--porcelain').stdout.strip():
        raise OrchError(f'{tree} has uncommitted changes')
    held = {l['lock'].split(':', 1)[-1] for l in locks(ws) if l['repo'] == repo.id and l['holder'] == args.wp}
    missing = [p for p in repo.ledger_paths if p not in held]
    if missing:
        raise OrchError(f'take the ledger locks first: ' + '; '.join(f'orch.py lock acquire {p} --wp {args.wp}'
                                                                     for p in missing))
    fragments = sorted((tree / repo.ledger_dir).glob('*.md'))
    if not fragments:
        print(f'{repo.id}: no ledger fragments in {repo.ledger_dir}/')
        return 0
    applied = []
    for fragment in fragments:
        lines = fragment.read_text(encoding='utf-8').splitlines()
        target = re.match(r'(?:<!--\s*)?ledger:\s*(\S+?)\s*(?:-->)?$', lines[0].strip()) if lines else None
        if target:
            lines = lines[1:]
        name = target.group(1) if target else (repo.ledger_paths[0] if len(repo.ledger_paths) == 1 else None)
        if name not in repo.ledger_paths:
            raise OrchError(f'{fragment.name}: name its ledger on the first line (ledger: <path>), one of '
                            + ', '.join(repo.ledger_paths))
        ledger = tree / name
        old = ledger.read_text(encoding='utf-8') if ledger.is_file() else ''
        ledger.write_text(old + ('' if not old or old.endswith('\n') else '\n') + '\n'.join(lines).strip('\n') + '\n',
                          encoding='utf-8')
        for step in (['add', '--', name], ['rm', '-q', '--', fragment.relative_to(tree).as_posix()]):
            done = streams.git(tree, *step)
            if done.returncode:
                raise OrchError(f'git {" ".join(step)}: {done.stderr.strip()}')
        applied.append(fragment.stem)
    committed = streams.git(tree, 'commit', '-q', '-m', f'ledger: apply {len(applied)} fragments ({", ".join(applied)})')
    if committed.returncode:
        raise OrchError(f'git commit failed: {committed.stderr.strip()}')
    sha = streams.git(tree, 'rev-parse', 'HEAD').stdout.strip()
    with state_io.transaction(ws.root):
        ws.journal(f'ledger applied in {repo.id}: {", ".join(applied)}', wp=args.wp, evidence=sha)
    print(f'{repo.id}: {len(applied)} ledger fragments applied in {sha[:10]} ({", ".join(applied)}); push it with '
          'the package that holds the locks')
    return 0


def cmd_accept(args):
    """ACCEPTED at the reviewed revision: the SHA and the report that deliver checks (gates G1, G2)."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('accept')
    r, module, _ = wp_context(ws, args.wp)
    guard_new_delivery(ws, args.wp)
    if r['status'] not in ('REVIEW', 'REVISE', 'ACCEPTED'):
        raise OrchError(f'{args.wp} is {r["status"]}: accept follows a review (REVIEW, REVISE or ACCEPTED)')
    report = (ws.root / args.report) if not Path(args.report).is_absolute() else Path(args.report)
    if not report.is_file():
        raise OrchError(f'{args.report}: no such review report')
    rel = os.path.relpath(report.resolve(), ws.root.resolve())
    sha = args.sha.lower()
    if not re.fullmatch(r'[0-9a-f]{7,40}', sha):
        raise OrchError(f'{args.sha}: a commit SHA of 7-40 hex characters')
    sha = resolve_commit(module.repo, sha)
    report_problems(ws, args.wp, report.read_text(encoding='utf-8'), rel, wp_context(ws, args.wp)[2])
    problem = review_policy.accept_problem(ws, args.wp, sha, report.read_text(encoding='utf-8'))
    if problem:
        raise OrchError(problem)
    # The PR URL is extracted by search, so an older free-text cell never refuses the acceptance.
    url = pr_url(r['pr'], module.repo)
    note = f'{url} (accepted {sha[:10]})' if url else f'(accepted {sha[:10]})'
    if r['status'] != 'ACCEPTED':
        cmd_set(argparse.Namespace(workspace=str(ws.root), wp=args.wp, column='status', text='ACCEPTED', quiet=True,
                                   evidence=f'{sha[:10]}; {rel}', internal=True))
    ws.journal(f'{args.wp}: accepted at {sha}', wp=args.wp, evidence=f'report {rel}')
    cmd_set(argparse.Namespace(workspace=str(ws.root), wp=args.wp, column='pr', text=note, quiet=True, evidence=None))
    print(f'{args.wp}: ACCEPTED at {sha[:10]} (report {rel})')
    return 0


def delivery_feature_integration(ws, args):
    """A named policy instead of --after-failure on every merge: merges into a feature or integration
    branch follow each other without waiting for the stand verification of the previous one. Every
    other gate stays; the merged packages are verified as a group afterwards (verify --env test each)."""
    config = ws.root / 'orch.yaml'
    if args.value == 'on':
        if not args.decision or not re.fullmatch(r'D-\d+', args.decision) or args.decision not in decision_ids(ws):
            raise OrchError('feature integration is the owner\'s decision: record it (orch.py decide D "...") and '
                            'pass --decision D-n')
        if delivery.settings(ws.config)['merge'] != 'orchestrator':
            raise OrchError('feature integration applies to merges by the orchestrator: delivery set merge orchestrator first')
        delivery.set_key(config, 'feature_integration', args.decision)
        ws.journal(f'delivery feature integration on by {args.decision}: the previous merge does not wait for its '
                   'stand verification; merged packages are verified as a group', evidence=args.decision)
    elif args.value == 'off':
        delivery.set_key(config, 'feature_integration', None)
        ws.journal('delivery feature integration off: every merge waits for the previous VERIFIED_TEST again',
                   evidence=args.decision or 'orch.py delivery set feature-integration off')
    else:
        raise OrchError('delivery set feature-integration on|off [--decision D-n]')
    print(f'feature integration: {args.value}' + (f' by {args.decision}' if args.value == 'on' else ''))
    return 0


def cmd_delivery(args):
    ws = Workspace(find_workspace(args.workspace))
    d = delivery.settings(ws.config)
    if args.action == 'show':
        for level in delivery.LEVELS:
            print(f'{level}: {d[level]}')
        print(f'enabled_by: {d["enabled_by"] or "—"}')
        print(f'hold: {d["hold"] or "—"}')
        print(f'feature_integration: {d["feature_integration"] or "—"}')
        for path in sorted((ws.root / 'release').glob('delivery-state-*.json')):
            print(path.name + ': ' + path.read_text(encoding='utf-8').strip())
        return 0
    ws.require_open('delivery set')
    if args.action == 'reconcile':
        wp = args.level
        if not re.fullmatch(r'D-\d+', str(args.decision)) or args.decision not in decision_ids(ws):
            raise OrchError('delivery reconcile WP needs --decision D-n after the owner checks the unknown outcome')
        r, module, _ = wp_context(ws, wp)
        if not streams.origin_name(module.repo) or not pr_url(r['pr'], module.repo):
            raise OrchError('delivery reconcile requires a hosted repository and recorded PR URL')
        facts = delivery.pr_facts(streams.origin_name(module.repo), pr_url(r['pr'], module.repo))
        if facts.get('state') != 'OPEN' or 'autoMergeRequest' not in facts or facts['autoMergeRequest'] is not None or \
                facts.get('mergeStateStatus') not in ('CLEAN', 'BLOCKED', 'BEHIND', 'DIRTY', 'UNSTABLE') or \
                not delivery.not_queued(streams.origin_name(module.repo), facts.get('number')):
            raise OrchError('PR is merged, queued or cannot be established as unmerged; reconcile served SHA/workflows and verify, do not retry delivery')
        delivery_stage(ws, wp, 'reconciled-open', facts.get('headRefOid', ''),
                       f'{args.decision}: PR OPEN, no auto-merge request or merge queue entry')
        return 0
    if args.level == 'feature-integration':
        return delivery_feature_integration(ws, args)
    if args.level not in delivery.LEVELS or args.value not in delivery.VALUES:
        raise OrchError(f'delivery set <{"|".join(delivery.LEVELS)}> <owner|orchestrator> [--decision D-n]; '
                        'delivery set feature-integration on|off [--decision D-n]')
    config = ws.root / 'orch.yaml'
    if args.value == 'orchestrator':
        if not args.decision or not re.fullmatch(r'D-\d+', args.decision):
            raise OrchError(f'handing {args.level} to the orchestrator is the owner\'s decision: ask the P-n question of '
                            'the deliver mode, record the answer (orch.py decide D "..."), then pass --decision D-n')
        if args.decision not in decision_ids(ws):
            raise OrchError(f'{args.decision} is not in decisions.md')
        if setup_denies(ws, args.decision, args.level):
            raise OrchError(f'{args.decision} records the settings confirmed at init, where {args.level} stays with the '
                            'owner: ask again and record the new answer with orch.py decide D "..."')
        if args.level == 'prod' and d['merge'] != 'orchestrator':
            raise OrchError('prod: orchestrator needs merge: orchestrator first')
        if setup_text(ws, args.decision) is None or not d['enabled_by']:  # D-1 does not replace a later decision (F-29).
            delivery.set_key(config, 'enabled_by', args.decision)
    delivery.set_key(config, args.level, args.value)
    ws.journal(f'delivery {args.level}: {args.value}' + (f' by {args.decision}' if args.decision else ''),
               evidence=args.decision or 'orch.py delivery set')
    print(f'delivery {args.level}: {args.value}')
    print('the orchestrator\'s settings follow the delivery levels: run orch.py settings orchestrator and restart the '
          'orchestrator with its start command (the plugin never edits a running session\'s settings)')
    return 0


def cmd_hold(args):
    ws = Workspace(find_workspace(args.workspace))
    reason = ' '.join(args.reason.split())
    delivery.set_key(ws.root / 'orch.yaml', 'hold', reason if args.action == 'hold' else None)
    ws.journal(f'delivery {"on hold" if args.action == "hold" else "resumed"}: {reason}', evidence=f'orch.py {args.action}')
    print(f'delivery {"on hold" if args.action == "hold" else "resumed"}: {reason}')
    return 0


LEDGER = {
    'en': {'title': '# Deliveries', 'intro': 'Every delivery and release by the orchestrator (orch.py deliver, orch.py '
           'release).', 'packages': '## Packages', 'releases': '## Releases',
           'deliveries': ('Date', 'WP', 'PR', 'Merge SHA', 'Stand run', 'Stand verification', 'Prod run',
                          'Prod verification', 'Rollback', 'Note'),
           'release_head': ('Date', 'Sheet', 'Repository', 'Backup', 'Promote', 'Prod SHA', 'Prod run',
                            'Prod verification', 'Rollback'),
           'merged': 'merged --{method}', 'after_failure': 'after failure by {decision}',
           'feature_integration': 'feature integration by {decision}: verified with its group',
           'sha_unknown': 'merge SHA unknown: stand not started', 'hold': 'hold', 'release': 'release {sheet}',
           'no_rollback_test': 'no rollback_test configured', 'upgraded': 'prod and rollback columns added (0.10.0)'},
    'ru': {'title': '# Доставки', 'intro': 'Каждая доставка и релиз оркестратора (orch.py deliver, orch.py release).',
           'packages': '## Пакеты', 'releases': '## Релизы',
           'deliveries': ('Дата', 'Пакет', 'PR', 'SHA слияния', 'Run стенда', 'Проверка стенда', 'Run прода',
                          'Проверка прода', 'Откат', 'Примечание'),
           'release_head': ('Дата', 'Лист', 'Репозиторий', 'Бэкап', 'Promote', 'SHA прода', 'Run прода',
                            'Проверка прода', 'Откат'),
           'merged': 'влит --{method}', 'after_failure': 'после сбоя по {decision}',
           'feature_integration': 'feature-интеграция по {decision}: проверка группой',
           'sha_unknown': 'SHA слияния неизвестен: стенд не запускался', 'hold': 'заморозка', 'release': 'релиз {sheet}',
           'no_rollback_test': 'rollback_test не задан', 'upgraded': 'добавлены колонки прода и отката (0.10.0)'},
}


def table_head(columns):
    return ['| ' + ' | '.join(columns) + ' |', '|' + '|'.join('-' * (len(c) + 2) for c in columns) + '|']


def raw_block(text, marker):
    """The lines of the marked table (marker, header, separator, rows) in text, or None."""
    if marker not in text:
        return None
    lines = text[text.index(marker):].split('\n')
    block = [lines[0]]
    for line in lines[1:]:
        if not line.startswith('|'):
            break
        block.append(line)
    return block


def deliveries_path(ws):
    """release/deliveries.md in the owner's language; a ledger written before 0.10.0 gets the prod and
    rollback columns and the releases table (its rows keep their values)."""
    path = ws.root / 'release' / 'deliveries.md'
    t = LEDGER[ws.lang]
    releases = '\n'.join([t['releases'], '', TABLES['releases'][0], *table_head(t['release_head'])]) + '\n'
    if not path.is_file():
        safe_edit.create(path, '\n'.join([t['title'], '', t['intro'], '', t['packages'], '', TABLES['deliveries'][0],
                                          *table_head(t['deliveries'])]) + '\n\n' + releases)
        return path
    text = path.read_text(encoding='utf-8')
    block = raw_block(text, TABLES['deliveries'][0])
    header = split_row(block[1]) if block and len(block) > 2 else None
    if header is not None and len(header) == 7:  # 0.9.x: date, wp, pr, merge_sha, stand_run, stand_verify, note
        rows = [split_row(line) for line in block[3:]]
        new = [block[0], *table_head(t['deliveries'])] + ['| ' + ' | '.join(c[:6] + ['—', '—', '—'] + c[6:]) + ' |'
                                                          for c in rows if c and len(c) == 7]
        safe_edit.replace_once(path, '\n'.join(block), '\n'.join(new))
        ws.journal(f'release/deliveries.md: {t["upgraded"]}', evidence='orch.py')
        text = path.read_text(encoding='utf-8')
    if TABLES['releases'][0] not in text:
        safe_edit.replace_once(path, text, text.rstrip('\n') + '\n\n' + releases)
    return path


def _ledger_update(ws, name, match, fresh, fields):
    """Update the last row of a ledger table for which match(cells) holds (only the given fields), or
    append fresh (a dict of column values) with the fields."""
    path = deliveries_path(ws)
    columns = TABLES[name][1]

    def transform(body):
        rows = [split_row(line) for line in body]
        hit = max((i for i, cells in enumerate(rows) if cells and len(cells) == len(columns) and match(cells)),
                  default=None)
        if hit is None:
            values = {c: '—' for c in columns}
            values.update(fresh, date=now_utc(), **fields)
            return body + [row([values[c] for c in columns])]
        cells = rows[hit]
        for key, value in fields.items():
            cells[columns.index(key)] = cell(value)
        return body[:hit] + ['| ' + ' | '.join(cells) + ' |'] + body[hit + 1:]
    ws.rewrite_table(path, name, transform)


def ledger_update(ws, name, match, fresh, fields):
    with state_io.transaction(ws.root):
        return _ledger_update(ws, name, match, fresh, fields)


def ledger(ws, wp, pr, sha, **fields):
    """The ledger row of a package merge (wp, merge SHA); only the given fields change."""
    ledger_update(ws, 'deliveries', lambda c: (c[1], c[3]) == (wp, sha[:12]),
                  {'wp': wp, 'pr': pr, 'merge_sha': sha[:12]}, {'pr': pr, **fields})


def ledger_prod(ws, wp, pr, **fields):
    """Prod columns of the newest ledger row of a package (a new row when the owner merged it)."""
    ledger_update(ws, 'deliveries', lambda c: c[1] == wp, {'wp': wp, 'pr': pr}, fields)


def release_row(ws, sheet, repo_id, **fields):
    ledger_update(ws, 'releases', lambda c: (c[1], c[2]) == (sheet, repo_id), {'sheet': sheet, 'repo': repo_id},
                  fields)


def ledger_rows(ws, name='deliveries'):
    """Rows of a ledger table as dicts, also from a ledger written before 0.10.0 (read-only)."""
    path = ws.root / 'release' / 'deliveries.md'
    if not path.is_file():
        return []
    block = raw_block(path.read_text(encoding='utf-8'), TABLES[name][0])
    columns = TABLES[name][1]
    out = []
    for line in (block or [])[3:]:
        cells = split_row(line)
        if cells and name == 'deliveries' and len(cells) == 7:
            cells = cells[:6] + ['—', '—', '—'] + cells[6:]
        if cells and len(cells) == len(columns):
            out.append(dict(zip(columns, cells)))
    return out


def owner_item(ws, text, where, dedup=None, closed_too=False):
    """Open an owner action R-n (once: an open item starting with dedup is reused, with closed_too
    also one the owner already closed); its id."""
    items = ws.table(ws.status, 'owner')[2] if closed_too else open_owner_items(ws)
    for item in items:
        if dedup and item['text'].strip('~').startswith(dedup):
            return plain_id(item['id'])
    cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='R', text=text, where=where, quiet=True))
    return plain_id(open_owner_items(ws)[-1]['id'])


def close_owner_items(ws, prefixes, fact):
    """Close the open owner items a later success answered (a GitHub refusal followed by a delivery)."""
    for item in open_owner_items(ws):
        if item['text'].startswith(tuple(prefixes)):
            cmd_owner(argparse.Namespace(workspace=str(ws.root), action='close', target=plain_id(item['id']),
                                         text=fact))


def owner_delivery_command(ws, module, r):
    pr = pr_url(r['pr'], module.repo) or '<PR URL>'
    return (f'gh pr merge {pr} --{delivery.merge_method(module)}'
            + (' --delete-branch' if delivery.repo_setting(module, 'delete_branch', True) is not False else ''))


def delivery_gates(ws, wp, args):
    """[(gate, ok, fact)], context: every gate of DELIVERY.md section 3 as a fact."""
    r, module, meta = wp_context(ws, wp)
    repo = module.repo
    gates = []
    sha, report = accepted_revision(ws, wp)
    report_ok = bool(report) and (ws.root / report).is_file()
    gates.append(('G1', r['status'] == 'ACCEPTED' and bool(sha) and report_ok,
                  f'status {r["status"]}; accepted revision {sha[:10] if sha else "none (orch.py accept)"}; '
                  f'report {report or "none"}'))
    name = streams.origin_name(repo)
    pr = pr_url(r['pr'], repo)
    facts = None
    if not pr or not name:
        gates.append(('G2', False, 'no PR link in the WP table or no hosted origin'))
    else:
        try:
            facts = delivery.pr_facts(name, pr)
            # GitHub computes mergeability lazily: UNKNOWN right after a push or a base change is
            # not a refusal. Poll a bounded number of times before G4 decides.
            for _ in range(int(os.environ.get('ORCH_MERGEABLE_POLLS', '5'))):
                if facts.get('state') != 'OPEN' or facts.get('mergeable') != 'UNKNOWN':
                    break
                time.sleep(int(os.environ.get('ORCH_POLL_INTERVAL', '15')))
                facts = delivery.pr_facts(name, pr)
        except delivery.DeliveryError as error:
            gates.append(('G2', False, f'gh pr view: {error}'))
            facts = None
    if facts is not None:
        head = str(facts.get('headRefOid') or '')
        same = bool(SHA40.fullmatch(sha or '')) and sha == head
        gates.append(('G2', same, f'PR head {head[:10] or "?"}, accepted {sha[:10] if sha else "none"}'
                      + ('' if same else ': new commits need a new review, not a merge')))
        ok, detail = delivery.pr_checks(name, facts.get('number'),
                                        delivery.repo_setting(module, 'nonblocking_checks'), decision_ids(ws))
        gates.append(('G3', ok, detail))
        base = verification.branch(module, 'test')
        title = str(facts.get('title') or '')
        g4 = facts.get('state') == 'OPEN' and facts.get('mergeable') == 'MERGEABLE' and \
            facts.get('baseRefName') == base and wp in title and f'[{ws.tag}]' in title
        gates.append(('G4', g4, f'state {facts.get("state")}, mergeable {facts.get("mergeable")}, base '
                      f'{facts.get("baseRefName")} (expected {base}), title {"has" if wp in title else "lacks"} {wp} '
                      f'and {"has" if f"[{ws.tag}]" in title else "lacks"} [{ws.tag}]'))
    else:
        gates += [('G3', False, 'no PR facts'), ('G4', False, 'no PR facts')]
    problems, notes = [], []
    if repo.merge_policy == 'sequential' and not ws.has_table(ws.status, 'merge'):
        problems.append('merge_policy sequential needs the merge queue table: run orch.py upgrade')
    if repo.merge_policy == 'sequential' and ws.has_table(ws.status, 'merge'):
        rows = [q for q in ws.table(ws.status, 'merge')[2] if q['repo'] == repo.id]
        queued = [q for q in rows if q['status'] == 'queued']
        if not queued or queued[0]['wp'] != wp:
            problems.append(f'not the head of the merge queue ({queued[0]["wp"] if queued else "empty"}; orch.py merge add)')
        merged = [q for q in rows if q['status'] == 'merged']
        feature = delivery.settings(ws.config)['feature_integration']
        batch = getattr(args, 'batch_members', None) or ()
        if merged and not feature and not args.after_failure and merged[-1]['wp'] in batch:
            # 0.22.0: inside an owner-approved batch the previous member is verified with the batch.
            feature = getattr(args, 'batch_decision', None)
        if merged and feature and not args.after_failure:
            last = merged[-1]['wp']
            if wp_context(ws, last)[0]['status'] not in ('VERIFIED_TEST', 'PROD', 'DONE'):
                notes.append(f'{"batch" if last in batch else "feature integration"} by {feature}: the previous merge '
                             f'{last} is verified with its group')
        if merged and not args.after_failure and not feature:
            last = merged[-1]['wp']
            previous, previous_module, _ = wp_context(ws, last)
            status = previous['status']
            stand_configured = (delivery.settings(ws.config)['stand'] == 'orchestrator' or
                                delivery.repo_setting(previous_module, 'deploy_test') or
                                delivery.repo_setting(previous_module, 'deploy_test_mode') or
                                delivery.repo_setting(previous_module, 'base_deploys') == 'staging' or
                                verification.conf(previous_module, 'integration_branch') or
                                verification.base_url(previous_module, 'test') or
                                verify_plan(ws, previous_module, 'test'))
            if stand_configured:
                last_sha = stand_sha(ws, last, repo)
                if status not in ('VERIFIED_TEST', 'PROD', 'DONE') or not acceptance.finalized(ws.root, last, 'test', last_sha):
                    problems.append(f'the previous merge {last} is {status}, not VERIFIED_TEST (or --after-failure D-n)')
            else:
                previous_pr = pr_url(previous['pr'], repo) or pr_url(merged[-1]['pr'], repo)
                proof = None
                if previous_pr and name:
                    try:
                        proof = verification.pr_state(name, previous_pr)
                    except RuntimeError as error:
                        problems.append(f'cannot confirm the previous merge {last}: {error}')
                if not proof or proof[0] != 'MERGED' or not SHA40.fullmatch(proof[1] or ''):
                    problems.append(f'the previous merge {last} is unconfirmed (or --after-failure D-n)')
    known, _ = lock_names(repo, meta)
    for name_ in dict.fromkeys(known + dispatch_lock_names(module, meta)):
        for lock in lock_conflicts(ws, repo, name_, wp):
            optional = (name_ in repo.resources and repo.on_demand(name_) and
                        not (name_ == 'staging' and (repo.push_deploys or
                             delivery.settings(ws.config)['stand'] == 'orchestrator')))
            if not optional or wp in waiting_of(lock):
                problems.append(f'lock {lock["lock"]} is held by {lock["holder"]}')
    gates.append(('G5', not problems, '; '.join(problems) or '; '.join(['queue and locks free', *notes])))
    findings = run_checks(repo, [meta['branch']] if meta.get('branch') else [])
    if delivery.settings(ws.config)['stand'] == 'orchestrator':
        try:
            delivery.stand_plan(module)
            shell = ws.config.get('shell', 'bash')
            delivery.shell_program(shell)
        except delivery.DeliveryError as error:
            findings.append(str(error))
    gates.append(('G6', not findings, '; '.join(findings) or (f'{len(repo.checks)} repository checks passed'
                                                              if repo.checks else 'no repository checks')))
    blocking = [i['id'] for i in open_owner_items(ws) if wp in i['text'] and delivery.BLOCKS.search(i['text'])]
    path = ws.wp_path(r['wp'])
    header = streams.wp_header(path.read_text(encoding='utf-8')) if path and path.is_file() else {}
    needed = re.findall(r'\bD-\d+\b', header.get('Decisions', header.get('Решения', '')) or '')
    missing = [d for d in needed if d not in decision_ids(ws)]
    # Where a merge into the base deploys production, deliver is a production release.
    live = str(delivery.repo_setting(module, 'base_deploys')) == 'prod'
    left = review_policy.release_findings(ws, [wp])[0] if live else []
    migrates = live and declared_migrations(ws, r)
    gates.append(('G7', not blocking and not missing and not left,
                  '; '.join(filter(None, [f'this merge deploys production, deferred findings: {", ".join(left)}' if left else '',f'blocking owner items {", ".join(blocking)}' if blocking else '',
                                          f'decisions not recorded: {", ".join(missing)}' if missing else '']))
                  or 'no blocking owner items; decisions recorded'))
    gates.append(('G8', True, 'checked by GitHub at merge time (a refusal becomes an owner item)'))
    spec = header.get('Specification', header.get('Спецификация', '')) or ''
    spec_needed = bool(spec.strip()) and not re.match(r'^\s*(<|—|-|none|нет)', spec.strip(), re.I)
    graph_ok = not spec_needed or (report_ok and bool(delivery.GRAPH_CHECKED.search(
        (ws.root / report).read_text(encoding='utf-8'))))
    gates.append(('G9', graph_ok, 'no specification reference' if not spec_needed else
                  ('review report says graph: checked' if graph_ok else 'the review report lacks "graph: checked"')))
    reread = Workspace(ws.root)  # re-read orch.yaml before every action
    fresh = delivery.settings(reread.config)
    invalid = delivery.errors(reread.config, decision_ids(reread))
    g10 = fresh['merge'] == 'orchestrator' and not fresh['hold'] and not invalid and not migrates and (
        not live or fresh['prod'] == 'orchestrator')
    gates.append(('G10', g10, f'merge {fresh["merge"]}' + (f', prod {fresh["prod"]} (this merge deploys production)' if live else '')
                  + ('; it runs production migrations and deliver makes no backup: the owner backs up and merges' if migrates else '')
                  + f', hold {fresh["hold"] or "none"}'
                  + (f'; configuration invalid: {"; ".join(invalid)}' if invalid else '')))
    return gates, {'row': r, 'module': module, 'facts': facts, 'sha': sha, 'name': name, 'pr': pr}


def gate_hints(ws, wp, gates, ctx):
    """Ready commands, in order, for every red gate of deliver: what to run next, not only why."""
    row, module, facts = ctx['row'], ctx['module'], ctx.get('facts') or {}
    name, pr, sha = ctx.get('name') or '<owner/repo>', ctx.get('pr') or '<PR URL>', ctx.get('sha')
    head = str(facts.get('headRefOid') or '<PR head sha>')
    number = facts.get('number') or '<n>'
    report = f'reports/{wp.lower()}-review-<date>.md'
    hints = {}
    for gate, ok, fact in gates:
        if ok:
            continue
        if gate == 'G1':
            hints[gate] = [f'orch.py review-start {wp} --pr {pr} --ref {head}',
                           f'orch.py accept {wp} {head} --report {report}']
        elif gate == 'G2':
            hints[gate] = ([f'orch.py review-start {wp} --pr {pr} --ref {head} --since {sha} --round <n>',
                            f'orch.py accept {wp} {head} --report {report}'] if facts else
                           [f'orch.py set {wp} pr <PR URL>', 'gh auth status'])
        elif gate == 'G3':
            hints[gate] = [f'gh pr checks {number} --repo {name}']
        elif gate == 'G4':
            base = verification.branch(module, 'test')
            steps = []
            if facts.get('mergeable') == 'CONFLICTING':
                steps.append(f'[{ws.tag}] REVISE {wp} :: {head[:10]} :: base merge only: merge origin/{base} into the '
                             'package branch, resolve the conflicts without any other change, push, report the new head')
            elif facts.get('mergeable') == 'UNKNOWN':
                steps.append(f'GitHub has not computed mergeability yet: orch.py deliver --check {wp} again later')
            if facts and facts.get('baseRefName') != base:
                steps.append(f'gh pr edit {number} --repo {name} --base {base}')
            title = str(facts.get('title') or '')
            if facts and (wp not in title or f'[{ws.tag}]' not in title):
                steps.append(f'gh pr edit {number} --repo {name} --title "[{ws.tag}] {wp}: <title>"')
            if facts and facts.get('state') != 'OPEN':
                steps.append(f'gh pr view {number} --repo {name} --json state,mergeCommit')
            hints[gate] = steps
        elif gate == 'G5':
            steps = []
            queue = ([q for q in ws.table(ws.status, 'merge')[2] if q['repo'] == module.repo.id]
                     if ws.has_table(ws.status, 'merge') else [])
            queued = [q for q in queue if q['status'] == 'queued']
            if not any(q['wp'] == wp for q in queued):
                steps.append(f'orch.py merge add {wp} --pr {pr}')
            elif queued[0]['wp'] != wp:
                first = queued[0]['wp']
                status = wp_context(ws, first)[0]['status']
                steps.append(f'queue head {first} is {status}: ' + (
                    f'orch.py deliver --check {first}' if status == 'ACCEPTED' else
                    f'review {first} first' if status in ('READY', 'REVIEW', 'REVISE', 'IN_PROGRESS') else
                    f'orch.py merge drop {first} only by an owner decision'))
            if 'not VERIFIED_TEST' in fact or 'unconfirmed' in fact:
                last = re.search(r'previous merge (\S+)', fact)
                if last:
                    steps.append(f'orch.py verify {last.group(1)} --env test')
                steps.append('or, by an owner decision: orch.py delivery set feature-integration on --decision D-n '
                             '(merges into an integration branch, verified as a group) or --after-failure D-n once')
            for holder in re.findall(r'lock (\S+) is held by (\S+)', fact):
                steps.append(f'lock {holder[0]} is held by {holder[1]}: wait for it, or orch.py lock list')
            hints[gate] = steps
        elif gate == 'G6':
            hints[gate] = [f'fix the repository checks on the package branch: {fact}']
        elif gate == 'G7':
            hints[gate] = ['orch.py owner (answer the blocking owner items)', 'orch.py decide D "<decision>"']
        elif gate == 'G9':
            hints[gate] = [f'check the specification graph, then add the exact line "graph: checked" to '
                           f'{report if not ctx.get("report") else ctx["report"]}']
        elif gate == 'G10':
            d = delivery.settings(Workspace(ws.root).config)
            hints[gate] = (['orch.py unhold "<analysis of the failure>"'] if d['hold'] else
                           ['orch.py delivery set merge orchestrator --decision D-n (an owner decision)'])
    return hints


def delivery_authority(ws, level, compensating=False):
    fresh = Workspace(ws.root)
    d = delivery.settings(fresh.config)
    invalid = delivery.errors(fresh.config, decision_ids(fresh))
    if invalid or d[level] != 'orchestrator' or (d['hold'] and not compensating):
        raise OrchError(f'{level}: delivery authority revoked, held or invalid: {invalid or d["hold"] or d[level]}')
    return fresh


def delivery_stage(ws, wp, phase, sha='', detail=''):
    path = ws.root / 'release' / f'delivery-state-{wp}.json'
    with state_io.transaction(ws.root):
        runtime_commands.save(path, json.dumps({'wp': wp, 'phase': phase, 'sha': sha, 'detail': detail}, indent=2) + '\n')
        ws.journal(f'{wp}: delivery phase {phase}', wp=wp, evidence=detail or sha)


def delivery_progress(ws, wp):
    path = ws.root / 'release' / f'delivery-state-{wp}.json'
    if not path.exists():
        return {}
    try:
        return json.loads(path.read_text(encoding='utf-8'))
    except (ValueError, OSError) as error:
        raise OrchError(f'preserve and reconcile {path}: {error}')


def cmd_deliver_batch(args):
    """deliver --batch WP1,WP2 --decision D-n (0.22.0): an owner-approved batch. Every package passes its
    own gates; merges go in order and the first failure stops the batch; the stand is deployed once, on
    the last merge; the composition (packages, merge SHAs) is recorded; each package is verified on its own."""
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('deliver')
    members = [w.strip() for w in args.batch.split(',') if w.strip()]
    if len(members) < 2 or len(set(members)) != len(members):
        raise OrchError('--batch takes two or more distinct packages: WP-A-01,WP-A-02')
    if not args.decision or args.decision not in decision_ids(ws):
        raise OrchError('a batch delivery is the owner\'s decision: record it (orch.py decide D "...") and pass '
                        '--decision D-n')
    if args.after_failure:
        raise OrchError('--after-failure does not apply to a batch; deliver the packages one by one instead')
    for wp in members:
        wp_context(ws, wp)
    if args.check:
        code = 0
        for n, wp in enumerate(members):
            print(f'## {wp}')
            code |= cmd_deliver(argparse.Namespace(**{**vars(args), 'wp': wp, 'batch': None, 'apply': False,
                                                      'check': True, 'batch_members': members[:n],
                                                      'batch_decision': args.decision}))
        print(f'deliver --check --batch: {"ready" if not code else "not ready"} (the next members are checked '
              'against the queue after each merge)')
        return code
    merged = []
    for n, wp in enumerate(members):
        last = n == len(members) - 1
        code = cmd_deliver(argparse.Namespace(**{**vars(args), 'wp': wp, 'batch': None, 'skip_stand': not last,
                                                  'batch_members': members[:n], 'batch_decision': args.decision}))
        row = wp_context(Workspace(ws.root), wp)[0]
        sha = next((r['merge_sha'] for r in reversed(ledger_rows(Workspace(ws.root))) if r['wp'] == wp), '—')
        if row['status'] in ('MERGED', 'TEST-APPLIED', 'DEPLOYED_TEST', 'VERIFYING', 'VERIFIED_TEST'):
            merged.append((wp, sha))
        if code and not (last and row['status'] in ('MERGED', 'DEPLOYED_TEST', 'VERIFYING')):
            print(f'batch stopped at {wp}: the remaining packages are not merged '
                  f'({", ".join(members[n + 1:]) or "none"})', file=sys.stderr)
            break
    date = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%d')
    release_dir = ws.root / 'release'
    release_dir.mkdir(exist_ok=True)
    number = len(list(release_dir.glob(f'batch-{date}-*.md'))) + 1
    path = release_dir / f'batch-{date}-{number}.md'
    lines = [f'# Batch {date}-{number} by {args.decision}', '',
             f'Members: {", ".join(members)}. Merged: {len(merged)} of {len(members)}. The stand was deployed once, '
             'on the last merge; every package is verified on its own.', '',
             '| WP | Merge SHA | Verification |', '|---|---|---|']
    lines += [f'| {wp} | {sha} | orch.py verify {wp} --env test |' for wp, sha in merged]
    with state_io.transaction(ws.root):
        safe_edit.create(path, '\n'.join(lines) + '\n')
        ws.journal(f'batch {date}-{number}: {len(merged)} of {len(members)} merged', evidence=args.decision)
    print(f'batch record: {os.path.relpath(path, ws.root)}')
    for wp, _ in merged:
        print(f'next: orch.py verify {wp} --env test')
    return 0 if len(merged) == len(members) else 1


def cmd_deliver(args):
    if getattr(args, 'batch', None):
        return cmd_deliver_batch(args)
    if not args.wp:
        raise OrchError('deliver takes a package, or --batch WP,WP --decision D-n')
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('deliver')
    d = delivery.settings(ws.config)
    r, module, _ = wp_context(ws, args.wp)
    progress = delivery_progress(ws, args.wp)
    if args.apply and progress and progress.get('phase') != 'reconciled-open':
        name = streams.origin_name(module.repo)
        pr = pr_url(r['pr'], module.repo)
        facts = delivery.pr_facts(name, pr) if name and pr else {}
        actual = (facts.get('mergeCommit') or {}).get('oid') if facts.get('state') == 'MERGED' else None
        if actual:
            print(f'{args.wp}: already merged at {actual}; phase {progress["phase"]}. Do not repeat merge/deploy. '
                  f'Reconcile workflow and served version, then orch.py verify {args.wp} --env test --sha {actual}')
        raise OrchError(f'{args.wp}: prior delivery phase {progress.get("phase")}; reconcile PR, workflow and served '
                        'version before any retry; no merge/deploy repeated')
    if d['merge'] != 'orchestrator':
        raise OrchError(f'delivery is done by the owner (delivery.merge: {d["merge"]}): the owner merges with '
                        f'`{owner_delivery_command(ws, module, r)}`; to hand merges to the orchestrator the owner '
                        'decides (D-n) and runs orch.py delivery set merge orchestrator --decision D-n')
    problems = delivery.errors(ws.config, decision_ids(ws))
    if problems:
        raise OrchError('delivery configuration is invalid, nothing is delivered: ' + '; '.join(problems))
    if args.after_failure:
        if not re.fullmatch(r'D-\d+', args.after_failure) or args.after_failure not in decision_ids(ws):
            raise OrchError(f'--after-failure takes the owner decision recorded in decisions.md (D-n), not '
                            f'{args.after_failure!r}')
    if not shutil_which('gh'):
        raise OrchError('deliver needs gh (gh auth login): gates read the PR, its checks and deploy runs')
    gates, ctx = delivery_gates(ws, args.wp, args)
    red = [g for g in gates if not g[1]]
    ctx['report'] = accepted_revision(ws, args.wp)[1]
    hints = gate_hints(ws, args.wp, gates, ctx)
    summary = (f'deliver --check {args.wp}: ready' if not red else
               f'deliver --check {args.wp}: {len(red)} red ({", ".join(g for g, _, _ in red)})')
    if getattr(args, 'json', False):
        print(json.dumps({'wp': args.wp, 'ready': not red, 'summary': summary,
                          'gates': [{'gate': g, 'ok': ok, 'fact': fact, 'next': hints.get(g, [])}
                                    for g, ok, fact in gates]}, ensure_ascii=False, indent=2))
    else:
        print(f'| Gate | Verdict | Fact |\n|------|---------|------|')
        for gate, ok, fact in gates:
            print(f'| {gate} | {"green" if ok else "RED"} | {cell(fact)} |')
        if hints:
            print('\nNext, in order:')
            for gate, steps in hints.items():
                for step in steps:
                    print(f'- {gate}: {step}')
        print('\n' + summary)
    if args.check:
        return 1 if red else 0
    if red:
        reasons = '; '.join(f'{g}: {f}' for g, _, f in red)
        ws.journal(f'{args.wp}: delivery refused: {reasons}', wp=args.wp, evidence='orch.py deliver --apply')
        print(f'deliver refused: {reasons}', file=sys.stderr)
        return 1
    facts, name, pr = ctx['facts'], ctx['name'], ctx['pr']
    method = delivery.merge_method(module)
    delete = delivery.repo_setting(module, 'delete_branch', True) is not False
    delivery_authority(ws, 'merge')
    delivery_stage(ws, args.wp, 'merge-requested', ctx['sha'])
    try:
        delivery.merge(name, facts['number'], method, delete, ctx['sha'])
    except delivery.DeliveryError as error:
        delivery_stage(ws, args.wp, 'unknown', ctx['sha'], str(error))
        item = (f'{args.wp}: GitHub refused the merge ({error}); a merge needs your rights or an approval: '
                f'{owner_delivery_command(ws, module, r)} ; expected: PR merged, then orch.py verify {args.wp} --env test')
        cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='R', text=item, where=pr, quiet=True))
        ws.journal(f'{args.wp}: merge refused by GitHub: {error}', wp=args.wp, evidence=pr)
        print(f'deliver: GitHub refused the merge: {error}; owner item opened (never bypassed)', file=sys.stderr)
        return 1
    interval = int(os.environ.get('ORCH_POLL_INTERVAL', '15'))
    merge_sha = ''
    for attempt in range(int(os.environ.get('ORCH_MERGE_POLLS', '6'))):  # GitHub fills mergeCommit with a delay
        try:
            after = delivery.pr_facts(name, pr)
        except delivery.DeliveryError:
            after = None
        merge_sha = ((after or {}).get('mergeCommit') or {}).get('oid') or ''
        if merge_sha and after.get('state') == 'MERGED' and SHA40.fullmatch(merge_sha):
            break
        merge_sha = ''
        time.sleep(interval)
    lt = LEDGER[ws.lang]
    feature = delivery.settings(ws.config)['feature_integration']
    after_note = (f'; after failure by {args.after_failure}' if args.after_failure else
                  f'; feature integration by {feature}' if feature else '')
    after_ledger = (('; ' + lt['after_failure'].format(decision=args.after_failure)) if args.after_failure else
                    ('; ' + lt['feature_integration'].format(decision=feature)) if feature else '')
    if not merge_sha:
        delivery_stage(ws, args.wp, 'unknown', detail='merge not confirmed; may be queued by GitHub')
        ledger(ws, args.wp, pr, 'unknown',
               note=f'merge not confirmed; {lt["sha_unknown"]}{after_ledger}')
        ws.journal(f'{args.wp}: merge not confirmed by GitHub: stand and verification not '
                   'started', wp=args.wp, evidence=pr)
        print(f'deliver: {args.wp} merge not confirmed; the merge commit is unknown yet: inspect '
              f'(gh pr view {pr} --json state,mergeCommit). Keep the current status; reconcile actual '
              'merge, workflow and served version before verification or retry.', file=sys.stderr)
        return 1
    close_owner_items(ws, [f'{args.wp}: GitHub refused the merge'],
                      f'merged by orch.py deliver at {merge_sha[:10]}')
    cmd_set(argparse.Namespace(workspace=str(ws.root), wp=args.wp, column='status', text='MERGED', quiet=True,
                               evidence=f'gh pr merge --{method}: {merge_sha[:10]} ({pr}){after_note}'))
    if ws.has_table(ws.status, 'merge') and any(q['wp'] == args.wp and q['status'] == 'queued'
                                               for q in ws.table(ws.status, 'merge')[2]):
        cmd_merge(argparse.Namespace(workspace=str(ws.root), action='done', wp=args.wp, pr=None, json=False,
                                     evidence=f'orch.py deliver: {merge_sha[:10]}'))
    note = lt['merged'].format(method=method) + after_ledger
    delivery_stage(ws, args.wp, 'not-started', merge_sha, 'merge confirmed; stand not started')
    ledger(ws, args.wp, pr, merge_sha, note=note)
    print(f'{args.wp}: merged ({method}) at {merge_sha[:10]}')
    if getattr(args, 'skip_stand', False):
        print(f'{args.wp}: stand deferred to the end of the batch')
        return 0
    if d['stand'] != 'orchestrator':
        print(f'stand: the owner\'s (delivery.stand: owner): after the deploy, orch.py verify {args.wp} --env test')
        return 0
    repo = module.repo
    fresh = delivery_authority(ws, 'stand')
    module = wp_context(fresh, args.wp)[1]
    mode, command, workflows = delivery.stand_plan(module)
    if mode == 'owner':
        print(f'{args.wp}: stand requires the owner; no deployment or rollback started')
        return 2
    delivery_stage(ws, args.wp, 'started', merge_sha, mode)
    if mode == 'workflow':
        ok, detail = True, ''
        for wf in workflows:
            ok, detail = delivery.wait_run(name, wf, merge_sha, verification.branch(module, 'test'),
                                           delivery.run_timeout(module), interval)
            if not ok:
                break
    elif mode == 'command':
        ok, detail = delivery.run_command(command, repo.local, delivery.run_timeout(module),
                                          fresh.config.get('shell', 'bash'),
                                          env=delivery.command_env('test', args.wp, merge_sha))
    else:
        ok, detail = True, 'automatic stand deployment declared; served SHA still needs verification'
    if ok and mode != 'workflow' and workflows:
        # A command may return before GitHub registers its deployment run. Wait
        # for configured workflow evidence rather than recording a false defect.
        for wf in workflows:
            delivery_authority(ws, 'stand')
            ok, run_detail = delivery.wait_run(name, wf, merge_sha, verification.branch(module, 'test'),
                                               delivery.run_timeout(module), interval)
            detail += '; ' + run_detail
            if not ok:
                break
    if not ok:
        delivery_stage(ws, args.wp, 'unknown', merge_sha, detail)
        return delivery_failure(ws, args.wp, module, pr, merge_sha, detail, stand_run=detail)
    delivery_stage(ws, args.wp, 'completed' if mode != 'automatic' else 'unknown', merge_sha, detail)
    ledger(ws, args.wp, pr, merge_sha, stand_run=detail, note=note)
    if not streams.git(repo.local, 'cat-file', '-e', f'{merge_sha}^{{commit}}').returncode == 0:
        fetched = streams.git(repo.local, 'fetch', '-q', 'origin', merge_sha)
        if fetched.returncode:
            owner_item(ws, f'{args.wp}: fetch merge revision {merge_sha} before verification: {fetched.stderr.strip()}', pr)
            return 2
    code = cmd_verify(argparse.Namespace(workspace=str(ws.root), wp=args.wp, env='test', sha=merge_sha,
                                         expect_version=None, dry_run=False, list=False))
    if code == 2:  # the deploy is still under way: not a failure, no hold, no rollback
        ws.journal(f'{args.wp}: merged; stand verification waits for the deploy run', wp=args.wp, evidence=pr)
        print(f'deliver: {args.wp} merged at {merge_sha[:10]}; verification waits for the deploy run: '
              f'orch.py verify {args.wp} --env test --sha {merge_sha[:12]} when it has finished', file=sys.stderr)
        return 2
    if code != 0:
        return delivery_failure(ws, args.wp, module, pr, merge_sha, 'stand verification failed',
                                stand_run=detail, verified=False)
    delivery_stage(ws, args.wp, 'completed', merge_sha, 'automatic verification PASS; live acceptance pending')
    ledger(ws, args.wp, pr, merge_sha, stand_run=detail, stand_verify='WAIT', note=note)
    print(f'{args.wp}: automatic checks PASS, live acceptance pending. Fill the report and verify finalize; '
          'the next merge and PROD remain blocked.')
    return 2


def delivery_failure(ws, wp, module, pr, sha, detail, stand_run='—', verified=None):
    """Stop: hold, defect (verify writes its own), rollback_test when configured, REVISE text."""
    delivery.set_key(ws.root / 'orch.yaml', 'hold', f'{wp}: {detail}')
    ws.journal(f'delivery on hold: {wp}: {detail}', wp=wp, evidence=pr)
    if verified is None:  # a deploy failure: the defect is written here (verify writes its own)
        write_bug(ws, wp, module, 'test', sha, 'release/deliveries.md',
                  [{'kind': 'deploy', 'target': detail, 'exit': '—', 'output': []}])
    rollback = delivery.repo_setting(module, 'rollback_test')
    note = LEDGER[ws.lang]['no_rollback_test']
    if rollback and delivery_progress(ws, wp).get('phase') == 'completed':
        previous = delivery.previous_sha(module.repo, sha) if '{previous_sha}' in rollback else None
        if '{previous_sha}' in rollback and not previous:
            note = f'rollback_test needs the previous SHA of {sha[:10]}, not found: the owner rolls back'
        else:
            fresh = delivery_authority(ws, 'stand', compensating=True)
            ok, out = delivery.run_command(rollback.replace('{previous_sha}', previous or ''), module.repo.local,
                                           delivery.run_timeout(module), fresh.config.get('shell', 'bash'),
                                           env=delivery.command_env('test', wp, previous))
            note = f'rollback_test: {out}'
    elif rollback:
        note = 'rollback not started: deployment did not complete or its outcome is unknown; owner reconciles facts'
        owner_item(ws, f'{wp}: reconcile PR, workflow and served SHA before retry or rollback; '
                      f'orch.py delivery show ; expected: the actual deployed revision is established',
                   f'release/delivery-state-{wp}.json')
    ledger(ws, wp, pr, sha, stand_run=stand_run, stand_verify='FAIL' if verified is False else '—', rollback=note,
           note=LEDGER[ws.lang]['hold'])
    ws.journal(f'{wp}: {note}', wp=wp, evidence='orch.py deliver')
    print(f'deliver: {wp}: {detail}; delivery is on hold (orch.py unhold "<reason>" after the analysis); {note}',
          file=sys.stderr)
    print(f'REVISE text for the module session: [{ws.tag}] REVISE {wp} :: stand failed after merge {sha[:10]}: '
          f'{detail} :: ref=release/deliveries.md', file=sys.stderr)
    return 1


# ---------------------------------------------------------------- release (production, DELIVERY.md sections 5-7)

RELEASE_TEXT = {
    'en': {
        'title': 'Release sheet {date}',
        'intro': 'Program `{program}`, release policy {policy}, made by `orch.py release --plan` at {now}. With '
                 'delivery.prod: orchestrator the orchestrator releases only by this sheet (`orch.py release --check '
                 '{rel}`, then `--apply {rel}`); otherwise the owner runs the steps below.',
        'packages': 'Packages', 'packages_head': ('WP', 'Repository', 'Module', 'Stand SHA', 'Migrations', 'PR'),
        'promote': 'Promote', 'promote_head': ('Repository', 'From', 'To', 'SHA', 'Method'),
        'defects': 'Open defects (blocker, critical, high)', 'none': 'none', 'steps': 'Steps',
        'unknown': 'unknown: verify on test first (orch.py verify {wp} --env test)',
        'diverged': 'none: the stand SHAs of the packages diverge; plan again after the stand',
        'step_check': 'Gates P1-P6: `orch.py release --check {rel}`; expected: every gate green.',
        'step_backup': 'Backup before the migrations of {repo}: `{command}`; expected: exit 0, the output in the '
                       'ledger (release/deliveries.md).',
        'step_pr': 'Promote {repo}: `gh pr create --repo {name} --base {prod} --head {integration} --title "{title}" '
                   '--body-file {rel}`, its checks green, then `gh pr merge <n> --repo {name} --merge`; expected: '
                   '{prod} contains {sha} and nothing the stand did not see.',
        'step_ff': 'Promote {repo}: from the clean clone {clone}: `git push origin {sha}:refs/heads/{prod}` (never '
                   'forced); expected: {prod} at {sha}.',
        'step_run': 'Prod deploy run of {repo}: `gh run list --repo {name} --workflow {workflow} --branch {prod}`; '
                    'expected: success for the promoted SHA.',
        'step_verify': 'Verify {wp}: `orch.py verify {wp} --env prod --sha <prod SHA>`; expected: PASS, status PROD; '
                       'DONE after the first live case or log line.',
        'step_failure': 'On a failure of {repo}: {rollback}; delivery goes on hold until the analysis. A database '
                        'is never rolled back by the orchestrator.',
        'rollback_cmd': '`{command}` (rollback_prod, only for a batch without migrations)',
        'rollback_none': 'no rollback_prod: an owner item with the rollback command',
    },
    'ru': {
        'title': 'Лист выкатки {date}',
        'intro': 'Программа `{program}`, политика релизов {policy}, собран `orch.py release --plan` в {now}. При '
                 'delivery.prod: orchestrator оркестратор выкатывает только по этому листу (`orch.py release --check '
                 '{rel}`, затем `--apply {rel}`); иначе шаги ниже выполняет владелец.',
        'packages': 'Пакеты', 'packages_head': ('Пакет', 'Репозиторий', 'Модуль', 'SHA стенда', 'Миграции', 'PR'),
        'promote': 'Promote', 'promote_head': ('Репозиторий', 'Откуда', 'Куда', 'SHA', 'Способ'),
        'defects': 'Открытые дефекты (blocker, critical, high)', 'none': 'нет', 'steps': 'Шаги',
        'unknown': 'неизвестен: сначала проверка на стенде (orch.py verify {wp} --env test)',
        'diverged': 'нет: SHA стенда пакетов расходятся; собрать лист заново после стенда',
        'step_check': 'Ворота P1-P6: `orch.py release --check {rel}`; ожидание: все ворота зелёные.',
        'step_backup': 'Бэкап перед миграциями {repo}: `{command}`; ожидание: код 0, вывод в ledger '
                       '(release/deliveries.md).',
        'step_pr': 'Promote {repo}: `gh pr create --repo {name} --base {prod} --head {integration} --title "{title}" '
                   '--body-file {rel}`, проверки зелёные, затем `gh pr merge <n> --repo {name} --merge`; ожидание: '
                   '{prod} содержит {sha} и ничего, чего не видел стенд.',
        'step_ff': 'Promote {repo}: из чистого клона {clone}: `git push origin {sha}:refs/heads/{prod}` (без force); '
                   'ожидание: {prod} на {sha}.',
        'step_run': 'Run выкладки прода {repo}: `gh run list --repo {name} --workflow {workflow} --branch {prod}`; '
                    'ожидание: success для SHA после promote.',
        'step_verify': 'Проверка {wp}: `orch.py verify {wp} --env prod --sha <SHA прода>`; ожидание: PASS, статус '
                       'PROD; DONE — после первого живого кейса или строки лога.',
        'step_failure': 'При сбое {repo}: {rollback}; доставка замораживается до разбора. Откат БД оркестратор не '
                        'делает никогда.',
        'rollback_cmd': '`{command}` (rollback_prod, только для партии без миграций)',
        'rollback_none': 'rollback_prod не задана: пункт владельцу с командой отката',
    },
}
SHA40 = re.compile(r'^[0-9a-f]{40}$')


def workspace_rel(ws, path):
    try:
        return str(path.resolve().relative_to(ws.root.resolve())).replace(os.sep, '/')
    except ValueError:
        return str(path)


def release_policy(ws):
    return delivery.settings(ws.config)['release_policy'] or 'batch'


def stand_sha(ws, wp, repo):
    """The SHA a package passed the stand at: the verify evidence of its VERIFIED_TEST, else the ledger."""
    short = None
    for r in ws.table(ws.status, 'journal')[2]:  # newest first
        if plain_id(r['wp']) == wp and '-> VERIFIED_TEST' in r['event']:
            match = re.search(r'verify --env test ([0-9a-f]{7,40})', r['evidence'])
            short = match.group(1) if match else None
            break
    if not short:
        passed = [x for x in ledger_rows(ws) if x['wp'] == wp and x['stand_verify'] == 'PASS']
        short = passed[-1]['merge_sha'] if passed and re.fullmatch(r'[0-9a-f]{7,40}', passed[-1]['merge_sha']) else None
    if not short or not repo.local.is_dir():
        return None
    return prodrelease.resolve(repo, short)


def promote_settings(module):
    method = str(delivery.repo_setting(module, 'promote') or 'pr')
    clone = delivery.repo_setting(module, 'release_clone')
    return method, (Path(os.path.expanduser(str(clone))) if clone else None)


def release_plan(ws, only=None):
    """Write release sheets for the VERIFIED_TEST packages (one sheet, or one per package with
    release_policy: per_package); their paths."""
    policy = release_policy(ws)
    rows = ws.wp_rows()
    wps = [wp for wp, r in sorted(rows.items()) if r['status'] == 'VERIFIED_TEST' and (only is None or wp in only)]
    wps = [wp for wp in wps if acceptance.finalized(ws.root, wp, 'test',
           stand_sha(ws, wp, wp_context(ws, wp)[1].repo))]
    if not wps:
        raise OrchError('release --plan: no package is VERIFIED_TEST (verified on the stand and not on prod yet)')
    if policy == 'per_package':  # one sheet per package: a package that has one keeps it
        planned = set()
        for sheet in (ws.root / 'release').glob('release-sheet-*.md'):
            try:
                planned |= {e['wp'] for e in ws.table(sheet, 'release')[2]}
            except OrchError:
                continue
        wps = [wp for wp in wps if wp not in planned]
        if not wps:
            raise OrchError('release --plan: every VERIFIED_TEST package already has its release sheet (per_package)')
    groups = [[wp] for wp in wps] if policy == 'per_package' else [wps]
    return [write_sheet(ws, group, policy) for group in groups]


def write_sheet(ws, wps, policy):
    state_version = runtime_commands.state_version(ws)
    t = RELEASE_TEXT[ws.lang]
    date = today()
    folder = ws.root / 'release'
    stem = f'release-sheet-{date}' + (f'-{wps[0].lower()}' if policy == 'per_package' else '')
    path, n = folder / f'{stem}.md', 2
    while path.exists():
        path, n = folder / f'{stem}-{n}.md', n + 1
    rel = str(path.relative_to(ws.root)).replace(os.sep, '/')
    entries, repos, fetched = [], {}, set()
    for wp in wps:
        r, module, _ = wp_context(ws, wp)
        repo = module.repo
        if repo.key not in fetched and repo.local.is_dir():
            prodrelease.fetch(repo, verification.branch(module, 'test'), verification.branch(module, 'prod'))
            fetched.add(repo.key)
        sha = stand_sha(ws, wp, repo)
        wp_file = ws.wp_path(r['wp'])
        header = streams.wp_header(wp_file.read_text(encoding='utf-8')) if wp_file and wp_file.is_file() else {}
        entries.append([wp, repo.id, module.id, sha or t['unknown'].format(wp=wp),
                        prodrelease.migrations(header) or '—', pr_url(r['pr'], repo) or '—'])
        repos.setdefault(repo.id, (module, []))[1].append(sha)
    promotes, steps = [], [t['step_check'].format(rel=rel)]
    title = f'[{ws.tag}] release {date}'
    for repo_id, (module, shas) in repos.items():
        repo = module.repo
        integration, prod = verification.branch(module, 'test'), verification.branch(module, 'prod')
        method, clone = promote_settings(module)
        batch = prodrelease.newest(repo, shas) if all(shas) and repo.local.is_dir() else None
        promotes.append([repo_id, integration, prod, batch or t['diverged'], method])
        name = streams.origin_name(repo) or repo.id
        backup = delivery.repo_setting(module, 'backup_prod')
        if backup and any(e[4] != '—' for e in entries if e[1] == repo_id):
            steps.append(t['step_backup'].format(repo=repo_id, command=backup))
        fmt = {'repo': repo_id, 'name': name, 'prod': prod, 'integration': integration, 'title': title, 'rel': rel,
               'sha': batch or '<SHA>', 'clone': clone or 'release_clone'}
        steps.append((t['step_ff'] if method == 'ff' else t['step_pr']).format(**fmt))
        steps += [t['step_run'].format(workflow=wf, **fmt) for wf in verification.workflows(module, 'prod')]
        steps += [t['step_verify'].format(wp=e[0]) for e in entries if e[1] == repo_id]
        rollback = delivery.repo_setting(module, 'rollback_prod')
        steps.append(t['step_failure'].format(repo=repo_id, rollback=t['rollback_cmd'].format(command=rollback)
                                              if rollback else t['rollback_none']))
    defects = [f'- {name} ({severity}, {env}, {status})' for name, severity, env, status in
               prodrelease.open_high_defects(ws.root)]
    blocking, noted = review_policy.release_findings(ws, [e[0] for e in entries])
    defects += [f'- {item}: {REPORT_TEXT[ws.lang]["blocks"]}' for item in blocking] + [f'- {item}' for item in noted]
    lines = [f'# {t["title"].format(date=date)}', '',
             t['intro'].format(program=ws.config.get('program'), policy=policy, now=now_utc(), rel=rel), '',
             f'## {t["packages"]}', '', TABLES['release'][0], *table_head(t['packages_head']),
             *[row(e) for e in entries], '', f'## {t["promote"]}', '', TABLES['promote'][0],
             *table_head(t['promote_head']), *[row(p) for p in promotes], '', f'## {t["defects"]}', '',
             *(defects or [t['none']]), '', f'## {t["steps"]}', '', *[f'{i}. {s}' for i, s in enumerate(steps, 1)], '']
    with state_io.transaction(ws.root):
        if runtime_commands.state_version(ws) != state_version:
            raise OrchError('program state changed while planning release; retry from current files')
        safe_edit.create(path, '\n'.join(lines))
        ws.journal(f'release sheet {rel}: {", ".join(wps)}', evidence='orch.py release --plan')
    return path


def resolve_sheet(ws, value):
    if value:
        path = Path(value) if Path(value).is_absolute() else ws.root / value
        if not path.is_file() or TABLES['release'][0] not in path.read_text(encoding='utf-8'):
            raise OrchError(f'{value}: not a release sheet (orch.py release --plan writes them)')
        return path
    rows = ws.wp_rows()
    for path in sorted((ws.root / 'release').glob('release-sheet-*.md'), key=lambda p: p.stat().st_mtime,
                       reverse=True):
        try:
            entries = ws.table(path, 'release')[2]
        except OrchError:
            continue
        if any(rows.get(e['wp'], {}).get('status') not in ('PROD', 'DONE') for e in entries):
            return path
    raise OrchError('no release sheet waits for a release: orch.py release --plan')


def release_gates(ws, path):
    """[(gate, ok, fact)], context: the release gates P1-P7 of DELIVERY.md section 5 as facts (P7 is
    checked after the release: ok None)."""
    rel = workspace_rel(ws, path)
    sheet = path.name
    entries = ws.table(path, 'release')[2]
    promotes = ws.table(path, 'promote')[2]
    rows = ws.wp_rows()
    _, modules, _ = ws.streams()
    gates, problems, facts, repos = [], [], [], {}
    for p in promotes:
        pkgs = [e for e in entries if e['repo'] == p['repo']]
        module = modules.get(pkgs[0]['module'].lower()) if pkgs else None
        if module is None:
            problems.append(f'{p["repo"]}: no module of the sheet is in orch.yaml')
            continue
        repo, integration, prod, method = module.repo, p['source'], p['target'], p['method']
        sha = p['sha'] if SHA40.match(p['sha']) else None
        configured, clone = promote_settings(module)
        now = (verification.branch(module, 'test'), verification.branch(module, 'prod'), configured)
        if (integration, prod, method) != now:
            problems.append(f'{repo.id}: the sheet promotes {integration} -> {prod} ({method}), orch.yaml now says '
                            f'{now[0]} -> {now[1]} ({now[2]}): plan again')
            continue
        if integration == prod:
            problems.append(f'{repo.id}: the integration and the prod branch are both {prod}: nothing to promote '
                            '(set prod_branch)')
            continue
        if not repo.local.is_dir():
            problems.append(f'{repo.id}: {repo.path} is not available locally')
            continue
        ok, detail = prodrelease.fetch(repo, integration, prod)
        if not ok:
            problems.append(f'{repo.id}: git fetch origin {integration} {prod}: {detail}')
            continue
        tip_int, tip_prod = prodrelease.resolve(repo, f'origin/{integration}'), prodrelease.resolve(repo, f'origin/{prod}')
        if not sha:
            problems.append(f'{repo.id}: the sheet has no promote SHA (stand SHAs unknown or diverged): plan again')
            continue
        if not tip_int or not tip_prod:
            problems.append(f'{repo.id}: origin/{integration if not tip_int else prod} does not exist')
            continue
        unknown = [e['wp'] for e in pkgs if not SHA40.match(e['stand_sha'])]
        outside = [e['wp'] for e in pkgs if SHA40.match(e['stand_sha'])
                   and not prodrelease.is_ancestor(repo, e['stand_sha'], sha)]
        if unknown or outside:
            problems.append(f'{repo.id}: stand SHA of {", ".join(unknown + outside)} unknown or not in {sha[:10]}')
        listed = {e['wp'] for e in pkgs}
        extra = []
        for other, r in rows.items():
            if other in listed or r['status'] not in streams.SATISFIED[:-2]:
                continue
            try:
                _, other_module, _ = wp_context(ws, other)
            except OrchError:
                continue
            if other_module.repo.key != repo.key:
                continue
            merged = stand_sha(ws, other, repo) or prodrelease.resolve(repo, next(
                (x['merge_sha'] for x in reversed(ledger_rows(ws)) if x['wp'] == other), '') or 'none')
            if merged and prodrelease.is_ancestor(repo, merged, sha) and not prodrelease.is_ancestor(repo, merged,
                                                                                                    tip_prod):
                extra.append(f'{other} ({r["status"]})')
        if extra:
            problems.append(f'{repo.id}: {sha[:10]} also ships {", ".join(extra)}, not in this sheet: release them '
                            'together (a batch sheet) or in merge order')
        if method not in prodrelease.PROMOTES:
            problems.append(f'{repo.id}: promote {method!r} is not pr or ff')
        elif method == 'pr' and tip_int != sha:
            problems.append(f'{repo.id}: origin/{integration} is at {tip_int[:10]}, the sheet promotes {sha[:10]}: '
                            'commits the stand has not passed (plan again after their verification)')
        elif method == 'ff' and not prodrelease.is_ancestor(repo, sha, tip_int):
            problems.append(f'{repo.id}: {sha[:10]} is not on origin/{integration}')
        content_ok, base = prodrelease.prod_content(repo, tip_prod, sha)
        restore = (f'to recover, revert the same change on {integration} through a package and the stand, or '
                   f'bring {prod} back to the code of {base[:10] if base else "the last promoted stand SHA"}; '
                   'then plan again')
        if prodrelease.is_ancestor(repo, sha, tip_prod):
            if content_ok:
                problems.append(f'{repo.id}: origin/{prod} already contains {sha[:10]}: nothing to promote '
                                f'(orch.py verify <WP> --env prod --sha {tip_prod[:12]})')
            else:
                problems.append(f'{repo.id}: origin/{prod} contains {sha[:10]} but not its code (a revert or a '
                                f'hand-resolved merge after it): never verify this sheet on prod; {restore}')
        elif method == 'ff' and not prodrelease.is_ancestor(repo, tip_prod, sha):
            problems.append(f'{repo.id}: origin/{prod} ({tip_prod[:10]}) is not an ancestor of {sha[:10]}: a '
                            'fast-forward is impossible (earlier promotes by PR left merge commits; use promote: pr)')
        elif method != 'ff' and prodrelease.own_commits(repo, tip_prod, sha):
            own = prodrelease.own_commits(repo, tip_prod, sha)
            problems.append(f'{repo.id}: origin/{prod} has {len(own)} commit(s) the stand never saw '
                            f'({", ".join(c[:10] for c in own[:3])}): a promote would not ship the same code; {restore}')
        elif method != 'ff' and not content_ok:
            problems.append(f'{repo.id}: the code on origin/{prod} ({tip_prod[:10]}) is not the code of '
                            f'{base[:10] if base else "?"}, the stand SHA of the last promote (a revert or a '
                            f'hand-resolved merge): a promote would not ship the stand code; {restore}')
        if method == 'ff':
            problem = prodrelease.clone_problem(clone, repo)
            if problem:
                problems.append(f'{repo.id}: {problem}')
        repos[repo.id] = {'module': module, 'repo': repo, 'name': streams.origin_name(repo), 'sha': sha,
                          'integration': integration, 'prod': prod, 'method': method, 'clone': clone,
                          'tip_prod': tip_prod, 'wps': [e['wp'] for e in pkgs]}
        mm = delivery.merge_method(module)
        how = 'ff' if method == 'ff' else 'pr merged with --merge' + (
            f'; merge_method {mm} is not used for a promote (it would give prod new commits)' if mm != 'merge' else '')
        facts.append(f'{repo.id}: {integration} {sha[:10]} (tip, passed the stand) -> {prod} {tip_prod[:10]} '
                     f'({how}; prod code = stand code of {base[:10] if base else "?"})')
    gates.append(('P1', bool(promotes) and not problems, '; '.join(problems) or '; '.join(facts) or 'no promote rows'))
    waiting = [f'{e["wp"]} {rows.get(e["wp"], {}).get("status", "has no row")}' for e in entries
               if rows.get(e['wp'], {}).get('status') != 'VERIFIED_TEST' or
               not acceptance.finalized(ws.root, e['wp'], 'test', e['stand_sha'])]
    gates.append(('P2', bool(entries) and not waiting, (f'not VERIFIED_TEST: {", ".join(waiting)}' if waiting else
                  f'{len(entries)} packages VERIFIED_TEST, batch by {rel}') if entries else 'the sheet lists no package'))
    defects = prodrelease.open_high_defects(ws.root)
    left, _ = review_policy.release_findings(ws, [e['wp'] for e in entries])
    open_items = [f'{n} ({s}, {e}, {st})' for n, s, e, st in defects] + left
    gates.append(('P3', not open_items, '; '.join(open_items[:5])
                  + ('; fix them (orch.py findings wave), or the owner lets them stay: orch.py findings set RB-n '
                     '--waive-prod D-n' if left else '')
                  or 'no open defect or deferred review finding of severity blocker, critical or high'))
    fresh = delivery.settings(Workspace(ws.root).config)  # re-read orch.yaml before every action
    mig = [e for e in entries if e['migrations'] not in ('—', '') or declared_migrations(ws, rows.get(e['wp']))]
    if not mig:
        gates.append(('P4', True, 'no migrations in the batch'))
    elif fresh['prod'] != 'orchestrator':
        gates.append(('P4', False, f'migrations in {", ".join(e["wp"] for e in mig)}: the owner releases '
                      '(delivery.prod: owner)'))
    elif fresh['prod_migrations'] != 'orchestrator':
        wps = ', '.join(e['wp'] for e in mig)
        item = owner_item(ws, f'Release {sheet}: migrations in {wps} with delivery.prod_migrations: owner: release '
                              f'this batch yourself by the sheet {rel} (backup first), or decide to hand prod '
                              'migrations over (orch.py delivery set prod_migrations orchestrator --decision D-n) ; '
                              f'expected: the release done, then orch.py verify <WP> --env prod',
                          rel, dedup=f'Release {sheet}: migrations', closed_too=True)
        gates.append(('P4', False, f'migrations in {wps}; prod_migrations: owner: owner item {item}'))
    else:
        missing = []
        for e in mig:
            report = accepted_revision(ws, e['wp'])[1]
            text = (ws.root / report).read_text(encoding='utf-8') if report and (ws.root / report).is_file() else ''
            if not prodrelease.migrations_reviewed(text):
                missing.append(f'{e["wp"]}: the review report lacks "migrations: safe, reversible"')
            module = modules.get(e['module'].lower())
            if module is not None and not delivery.repo_setting(module, 'backup_prod'):
                missing.append(f'{e["wp"]}: repo {e["repo"]} has no backup_prod')
        gates.append(('P4', not missing, '; '.join(missing) or f'migrations in {", ".join(e["wp"] for e in mig)} '
                      'reviewed safe and reversible; backup_prod runs before the promote (output in the ledger)'))
    notes, ok5 = [], True
    now = clock()
    tz = dt.timezone.utc
    if fresh['release_window']:
        try:
            spec = prodrelease.parse_window(fresh['release_window'])
            tz = spec[3]
            inside, local = prodrelease.in_window(spec, now)
            ok5 = ok5 and inside
            notes.append(f'{local.strftime("%a %H:%M")} {"inside" if inside else "outside"} the window '
                         f'{fresh["release_window"]}')
        except prodrelease.WindowError as error:
            ok5 = False
            notes.append(str(error))
    else:
        notes.append('no release window')
    limit = fresh['max_prod_releases_per_day']
    day = now.astimezone(tz).date()
    done = {x['sheet'] for x in ledger_rows(ws, 'releases') if x['promote'] not in ('—', '')
            and prodrelease.local_date(x['date'], tz) == day}
    if isinstance(limit, int) and limit > 0:
        ok5 = ok5 and len(done - {sheet}) < limit
        notes.append(f'{len(done - {sheet})} of {limit} releases today')
    else:
        notes.append(f'{len(done)} releases today, no daily limit')
    gates.append(('P5', ok5, '; '.join(notes)))
    invalid = delivery.errors(Workspace(ws.root).config, decision_ids(ws))
    ok6 = fresh['prod'] == 'orchestrator' and not fresh['hold'] and not invalid
    gates.append(('P6', ok6, f'prod {fresh["prod"]}, hold {fresh["hold"] or "none"}'
                  + (f'; configuration invalid: {"; ".join(invalid)}' if invalid else '')))
    blind = []
    for e in entries:
        module = modules.get(e['module'].lower())
        if module is None or not verify_plan(ws, module, 'prod'):
            blind.append(f'{e["wp"]} (module {e["module"]})')
    gates.append(('P7', None if not blind else False, 'after the release: the prod deploy run, verify_prod of every '
                  'package (orch.py verify --env prod), then DONE after the first live case or log line' if not blind
                  else f'nothing to verify on prod for {", ".join(blind)}: set verify_prod, version_url or '
                  'deploy_workflows for prod before a release'))
    return gates, {'entries': entries, 'repos': repos, 'migrations': {e['wp'] for e in mig}, 'rel': rel,
                   'sheet': sheet}


def declared_migrations(ws, r):
    """The Migrations row of a package file now (it may have changed after the sheet was made)."""
    path = ws.wp_path(r['wp']) if r else None
    return prodrelease.migrations(streams.wp_header(path.read_text(encoding='utf-8'))) if path and path.is_file() else None


def owner_release_command(ws, rel):
    return (f'the release is done by the owner (delivery.prod: owner): the steps are in {rel}; to hand releases to '
            'the orchestrator the owner decides (D-n) and runs orch.py delivery set prod orchestrator --decision D-n')


def cmd_release(args):
    ws = Workspace(find_workspace(args.workspace))
    ws.require_open('release')
    if args.plan:
        for path in release_plan(ws):
            print(f'release sheet: {path}')
        return 0
    path = resolve_sheet(ws, args.sheet)
    rel = workspace_rel(ws, path)
    if args.apply:
        d = delivery.settings(ws.config)
        if d['prod'] != 'orchestrator':
            raise OrchError(owner_release_command(ws, rel))
        problems = delivery.errors(ws.config, decision_ids(ws))
        if problems:
            raise OrchError('delivery configuration is invalid, nothing is released: ' + '; '.join(problems))
        if not shutil_which('gh'):
            raise OrchError('release needs gh (gh auth login): the promote PR, its checks and the deploy runs')
    gates, ctx = release_gates(ws, path)
    print('| Gate | Verdict | Fact |\n|------|---------|------|')
    for gate, ok, fact in gates:
        print(f'| {gate} | {"after" if ok is None else "green" if ok else "RED"} | {cell(fact)} |')
    red = [g for g in gates if g[1] is False]
    if args.check:
        return 1 if red else 0
    if red:
        reasons = '; '.join(f'{g}: {f}' for g, _, f in red)
        ws.journal(f'release {ctx["sheet"]} refused: {reasons}', evidence='orch.py release --apply')
        print(f'release refused: {reasons}', file=sys.stderr)
        return 1
    return release_apply(ws, path, ctx)


def release_apply(ws, path, ctx):
    sheet, rel = ctx['sheet'], ctx['rel']
    interval = int(os.environ.get('ORCH_POLL_INTERVAL', '15'))
    title = f'[{ws.tag}] release {today()}'
    refused = [f'Release {sheet}: GitHub refused', f'Release {sheet}: the promote']
    digest = []
    for repo_id, info in ctx['repos'].items():
        module, repo, name, sha = info['module'], info['repo'], info['name'], info['sha']
        entries = [e for e in ctx['entries'] if e['repo'] == repo_id]
        delivery_authority(ws, 'prod')
        timeout = delivery.run_timeout(module)
        has_migrations = any(e['wp'] in ctx['migrations'] for e in entries)
        if has_migrations:  # P4 green: prod_migrations orchestrator, reviewed, backup_prod configured
            delivery_authority(ws, 'prod_migrations')
            ok, out = delivery.run_command(delivery.repo_setting(module, 'backup_prod'), repo.local, timeout,
                                           ws.config.get('shell', 'bash'),
                                           env=delivery.command_env('prod', ' '.join(e['wp'] for e in entries), sha))
            release_row(ws, sheet, repo_id, backup=out)
            ws.journal(f'release {sheet}: {repo_id} backup_prod: {out}', evidence='release/deliveries.md')
            if not ok:
                owner_item(ws, f'Release {sheet}: the promote of {repo_id} stopped: backup_prod failed ({out}); '
                               'production is unchanged ; expected: a working backup, then orch.py release --apply '
                               f'{rel}', rel)
                print(f'release: backup_prod failed for {repo_id}: {out}; nothing promoted', file=sys.stderr)
                return 1
        prod_sha, promote_note = '', ''
        try:
            if info['method'] == 'ff':  # git refuses anything but a fast-forward: prod becomes exactly sha
                delivery_authority(ws, 'prod')
                prodrelease.ff_push(info['clone'], sha, info['prod'])
                prod_sha, promote_note = sha, f'git push origin {sha[:12]}:{info["prod"]} ({info["clone"]})'
            else:
                existing = prodrelease.open_promote_pr(name, info['prod'], info['integration'])
                url = existing['url'] if existing else prodrelease.create_promote_pr(
                    name, info['prod'], info['integration'], title, path)
                facts = delivery.pr_facts(name, url)
                if str(facts.get('headRefOid') or '') != sha:
                    ws.journal(f'release {sheet}: promote PR {url} head {str(facts.get("headRefOid"))[:10]} is not '
                               f'{sha[:10]}: refused', evidence=url)
                    print(f'release: the promote PR {url} is at {str(facts.get("headRefOid"))[:10]}, the sheet '
                          f'promotes {sha[:10]}: plan again; nothing merged', file=sys.stderr)
                    return 1
                ok, detail = prodrelease.wait_checks(name, facts['number'], timeout, interval,
                                                  delivery.repo_setting(module, 'nonblocking_checks'), decision_ids(ws))
                if not ok:
                    owner_item(ws, f'Release {sheet}: the promote PR checks of {repo_id} are not green ({detail}): '
                                   f'{url} ; expected: green checks, then orch.py release --apply {rel}', url)
                    ws.journal(f'release {sheet}: promote checks not green: {detail}', evidence=url)
                    print(f'release: promote PR checks not green ({detail}); owner item opened', file=sys.stderr)
                    return 1
                # The prod tip again, right before the merge: GitHub merges into whatever the tip is now.
                fetched, fetch_detail = prodrelease.fetch(repo, info['prod'])
                now = prodrelease.resolve(repo, f'origin/{info["prod"]}') if fetched else None
                if now != info['tip_prod']:
                    moved = (f'origin/{info["prod"]} moved from {info["tip_prod"][:10]} to {now[:10]} since the gates'
                             if now else f'origin/{info["prod"]} cannot be read ({fetch_detail})')
                    ws.journal(f'release {sheet}: {moved}: promote refused', evidence=url)
                    print(f'release: {moved}; nothing merged: check the new commits, then release --check again',
                          file=sys.stderr)
                    return 1
                delivery_authority(ws, 'prod')
                delivery.merge(name, facts['number'], 'merge', False, facts['headRefOid'])  # a merge commit keeps the stand SHA reachable
                for _ in range(int(os.environ.get('ORCH_MERGE_POLLS', '6'))):
                    try:
                        actual = delivery.pr_facts(name, url)
                        prod_sha = ((actual.get('mergeCommit') or {}).get('oid') or '') if actual.get('state') == 'MERGED' else ''
                    except delivery.DeliveryError:
                        prod_sha = ''
                    if prod_sha:
                        break
                    time.sleep(interval)
                promote_note = url
        except delivery.DeliveryError as error:
            owner_item(ws, f'Release {sheet}: GitHub refused the promote of {repo_id} ({error}); it needs your rights '
                           f'or an approval: the promote steps of {rel} ; expected: {info["prod"]} contains '
                           f'{sha[:10]}, then orch.py verify <WP> --env prod', rel)
            ws.journal(f'release {sheet}: promote refused: {error}', evidence=rel)
            print(f'release: the promote of {repo_id} was refused: {error}; owner item opened (never bypassed)',
                  file=sys.stderr)
            return 1
        # Production has moved: from here on every error ends in a hold, a defect and an owner item.
        try:
            code = release_after_promote(ws, sheet, rel, info, entries, sha, prod_sha, promote_note, has_migrations,
                                         refused, interval, digest)
        except (OrchError, delivery.DeliveryError, safe_edit.EditError, streams.StreamError, OSError,
                subprocess.SubprocessError) as error:
            return release_stop(ws, sheet, info, entries, prod_sha, f'{type(error).__name__}: {error}')
        if code is not None:
            return code
    if any(ws.wp_rows().get(e['wp'], {}).get('status') not in ('PROD', 'DONE') for e in ctx['entries']):
        print(f'release {sheet}: deployments checked; live prod acceptance pending for every unfinalized package')
        return 2
    text = (f'FYI, no action needed: release {sheet} is on prod: {"; ".join(digest)}; verify_prod passed; DONE follows '
            'the first live case or log line (verify mode) ; close this item when read')
    close_owner_items(ws, [f'Release {sheet}: migrations'], f'released by orch.py release {sheet}')
    owner_item(ws, text, 'release/deliveries.md')
    ws.journal(f'release {sheet}: PROD ({"; ".join(digest)})', evidence='release/deliveries.md')
    print(f'release {sheet}: PROD: {"; ".join(digest)}')
    print('next: the first live case or log line of each package (verify mode), then DONE')
    return 0


def release_after_promote(ws, sheet, rel, info, entries, sha, prod_sha, promote_note, has_migrations, refused,
                          interval, digest):
    """Content check, prod run and verification of one repository after its promote; None when the
    repository is on prod, else the exit code."""
    module, repo, name, repo_id = info['module'], info['repo'], info['name'], info['repo'].id
    close_owner_items(ws, refused, f'promoted by orch.py release: {promote_note}')
    release_row(ws, sheet, repo_id, promote=promote_note, prod_sha=prod_sha or 'unknown')
    if not prod_sha:
        return release_stop(ws, sheet, info, entries, '', f'{repo_id} merged ({promote_note}), but GitHub has not '
                            'reported the merge commit: the code on prod is unchecked')
    ws.journal(f'release {sheet}: {repo_id} {sha[:10]} promoted to {info["prod"]} at {prod_sha[:10]}',
               evidence=promote_note)
    fetched, detail = prodrelease.fetch(repo, info['prod'])
    if not fetched or not prodrelease.same_content(repo, prod_sha, sha):
        return release_stop(ws, sheet, info, entries, prod_sha, (
            f'the code on {info["prod"]} at {prod_sha[:10]} is not the code of the stand SHA {sha[:10]} (git diff '
            f'--stat {sha[:12]} {prod_sha[:12]})' if fetched else f'git fetch origin {info["prod"]}: {detail}'))
    ok, run_detail = True, 'no prod deploy_workflows: production deploys by itself'
    for wf in verification.workflows(module, 'prod'):
        ok, run_detail = delivery.wait_run(name, wf, prod_sha, info['prod'], delivery.run_timeout(module), interval)
        if not ok:
            break
    release_row(ws, sheet, repo_id, prod_run=run_detail)
    for e in entries:
        ledger_prod(ws, e['wp'], e['pr'], prod_run=run_detail, note=LEDGER[ws.lang]['release'].format(sheet=sheet))
    if not ok:
        return release_failure(ws, sheet, info, entries, prod_sha, run_detail, has_migrations, deploy=True)
    for e in entries:
        code = cmd_verify(argparse.Namespace(workspace=str(ws.root), wp=e['wp'], env='prod', sha=prod_sha,
                                             expect_version=None, dry_run=False, list=False))
        if code == 2:
            release_row(ws, sheet, repo_id, prod_verify='WAIT')
            ws.journal(f'release {sheet}: prod verification of {e["wp"]} waits for the deploy run', evidence=rel)
            print(f'release: prod verification waits for the deploy run: orch.py verify {e["wp"]} --env prod '
                  f'--sha {prod_sha[:12]} when it has finished', file=sys.stderr)
            return 2
        if code != 0:
            ledger_prod(ws, e['wp'], e['pr'], prod_verify='FAIL')
            release_row(ws, sheet, repo_id, prod_verify='FAIL')
            return release_failure(ws, sheet, info, entries, prod_sha, f'{e["wp"]}: prod verification failed',
                                   has_migrations, deploy=False)
        ledger_prod(ws, e['wp'], e['pr'], prod_verify='WAIT')
    release_row(ws, sheet, repo_id, prod_verify='WAIT')
    print(f'release {sheet}: automatic prod checks PASS; verify finalize every package before PROD')
    digest.append(f'{", ".join(e["wp"] for e in entries)} ({repo_id}) at {prod_sha[:10]}')
    return None


def release_stop(ws, sheet, info, entries, prod_sha, detail):
    """An error after the promote: production moved but nothing proves its code. Hold, defect, owner
    item; no package gets PROD, no rollback is guessed."""
    repo, prev, sha = info['repo'], info['tip_prod'], info['sha']
    wps = [e['wp'] for e in entries]
    write_bug(ws, wps[0], info['module'], 'prod', prod_sha or sha, 'release/deliveries.md',
              [{'kind': 'release', 'target': detail, 'exit': '—', 'output': []}])
    delivery.set_key(ws.root / 'orch.yaml', 'hold', f'release {sheet}: {detail}')
    ws.journal(f'delivery on hold: release {sheet}: {detail}', evidence='release/deliveries.md')
    item = owner_item(ws, f'Release {sheet}: stopped after the promote of {repo.id}: {detail}; {info["prod"]} may run '
                          f'code no gate approved and no package got PROD: compare it with the stand (git diff --stat '
                          f'{sha[:12]} origin/{info["prod"]}) and bring it back to {prev[:10]} if needed ; expected: '
                          f'the analysis, then orch.py unhold "<analysis>"', 'release/deliveries.md')
    note = f'stopped after the promote; owner item {item}'
    release_row(ws, sheet, repo.id, prod_verify='—', rollback=note)
    for e in entries:
        ledger_prod(ws, e['wp'], e['pr'], rollback=note, note=LEDGER[ws.lang]['hold'])
    print(f'release: {repo.id}: {detail}; every delivery is on hold, no package got PROD; {note}', file=sys.stderr)
    return 1


def release_failure(ws, sheet, info, entries, prod_sha, detail, has_migrations, deploy):
    """Production failed: defect, hold of every delivery, rollback_prod only for a batch without
    migrations, otherwise an owner item with a ready command. Never a database rollback."""
    module, repo, prev = info['module'], info['repo'], info['tip_prod']
    wps = [e['wp'] for e in entries]
    if deploy:  # a verification failure writes its own defect
        write_bug(ws, wps[0], module, 'prod', prod_sha, 'release/deliveries.md',
                  [{'kind': 'deploy', 'target': detail, 'exit': '—', 'output': []}])
    delivery.set_key(ws.root / 'orch.yaml', 'hold', f'release {sheet}: {detail}')
    ws.journal(f'delivery on hold: release {sheet}: {detail}', evidence='release/deliveries.md')
    rollback = delivery.repo_setting(module, 'rollback_prod')
    command = rollback.replace('{previous_sha}', prev) if rollback else None
    if command and not has_migrations and not deploy:
        delivery_authority(ws, 'prod', compensating=True)
        ok, out = delivery.run_command(command, repo.local, delivery.run_timeout(module), ws.config.get('shell', 'bash'),
                                       env=delivery.command_env('prod', ' '.join(wps), prev))
        note = f'rollback_prod: {out}'
        if not ok:
            owner_item(ws, f'Release {sheet}: production failed at {prod_sha[:10]} ({detail}) and rollback_prod '
                           f'failed ({out}): restore {info["prod"]} to {prev[:10]} yourself ; expected: prod serves '
                           f'{prev[:10]}, then orch.py unhold "<analysis>"', 'release/deliveries.md')
    else:
        if not command:
            branch = f'revert-release-{today()}'
            revert = (f'git revert --no-edit -m 1 {prod_sha}' if info['method'] == 'pr' else
                      f'git revert --no-edit {prev}..{prod_sha}')
            command = (f'git fetch origin && git switch -c {branch} origin/{info["prod"]} && {revert} && git push -u '
                       f'origin {branch} && gh pr create --repo {info["name"]} --base {info["prod"]} --head {branch} '
                       '--fill')
        reason = ('the batch has migrations: the orchestrator never rolls back a database' if has_migrations
                  else 'production deployment outcome unknown; reconcile before rollback' if rollback and deploy
                  else 'no rollback_prod configured')
        item = owner_item(ws, f'Release {sheet}: production failed at {prod_sha[:10]} ({detail}); {reason}: roll back '
                              f'to {prev[:10]} with `{command}`; database changes need your decision ; expected: prod '
                              f'serves {prev[:10]}, then orch.py unhold "<analysis>"', 'release/deliveries.md')
        note = f'not run: {reason}; owner item {item}'
    release_row(ws, sheet, repo.id, rollback=note)
    for e in entries:
        ledger_prod(ws, e['wp'], e['pr'], rollback=note, note=LEDGER[ws.lang]['hold'])
    ws.journal(f'release {sheet}: {note}', evidence='orch.py release')
    print(f'release: {repo.id}: {detail}; every delivery is on hold (orch.py unhold "<reason>" after the analysis); '
          f'{note}', file=sys.stderr)
    return 1


def shlex_quote(text):
    import shlex
    return shlex.quote(text)


def cmd_overlap(args):
    ws = Workspace(find_workspace(args.workspace))
    repos, modules, errors = ws.streams()
    findings = [('declared', e) for e in errors if 'overlap' in e]
    rows = ws.wp_rows()
    live = {}
    for wp, r in rows.items():
        if r['status'] in streams.ACTIVE + ('READY',):
            try:
                live[wp] = wp_context(ws, wp)
            except OrchError as error:
                findings.append(('declared', str(error)))
    items = sorted(live.items())
    for i, (a, (ra, ma, meta_a)) in enumerate(items):
        for b, (rb, mb, meta_b) in items[i + 1:]:
            if ma.repo.key != mb.repo.key:
                continue
            for x, y in streams.overlap_outside_shared(meta_a['paths'], meta_b['paths'],
                                                       ma.repo.shared_paths):
                findings.append(('declared', f'{a} and {b}: paths overlap outside shared paths: {x} ~ {y}'))
            for x in meta_a['shared']:
                for y in meta_b['shared']:
                    if streams.patterns_overlap(x, y):
                        findings.append(('declared', f'{a} and {b} shared paths collide: {x} ~ {y}; '
                                         'serialize or narrow to concrete paths'))
            for res in sorted(set(meta_a['resources']) & set(meta_b['resources'])):
                if res in ma.repo.resources and not ma.repo.on_demand(res):
                    findings.append(('declared', f'{a} and {b} both declare resource {res}: '
                                     'serialize them with the lock'))
    if not args.planned:
        held = {}
        for lock in locks(ws):
            held.setdefault(lock['holder'], []).append(lock['lock'].split(':', 1)[-1])
        touched = {}
        for wp, (r, module, meta) in items:
            if r['status'] not in streams.ACTIVE or not module.repo.local.is_dir():
                continue
            branch = meta['branch']
            files = streams.branch_files(module.repo, branch) if branch else None
            if files is None:
                findings.append(('actual', f'{wp}: branch {branch or "?"} not found in {module.repo.path}'))
                continue
            for f in files:
                touched.setdefault((module.repo.key, f), []).append(wp)
            findings.extend(('actual', text) for text in file_findings(wp, meta, module.repo, files,
                                                                        held.get(wp, [])))
        for (_, f), wps in sorted(touched.items(), key=lambda kv: kv[0][1]):
            if len(wps) > 1:
                findings.append(('actual', f'{" and ".join(wps)} both change {f}'))
        if not args.no_checks:
            branches = {}
            for wp, (r, module, meta) in items:
                if r['status'] in streams.ACTIVE and meta['branch']:
                    branches.setdefault(module.repo.key, []).append(meta['branch'])
            seen = {}
            for module in modules.values():
                seen[module.repo.key] = module.repo
            seen.update({r.key: r for r in repos.values()})
            for key, repo in seen.items():
                findings.extend(('check', text) for text in run_checks(repo, branches.get(key, [])))
    if args.json:
        print(json.dumps([{'kind': k, 'finding': f} for k, f in findings], ensure_ascii=False, indent=2))
    else:
        for kind, finding in findings:
            print(f'[{kind}] {finding}')
        if not findings:
            print('overlap: none')
    return 1 if findings else 0


def disk_floor(ws):
    """orch.yaml disk.min_free_gb (default 2; 0 turns the check off)."""
    block = ws.config.get('disk') if isinstance(ws.config.get('disk'), dict) else {}
    value = block.get('min_free_gb', 2)
    return value if isinstance(value, (int, float)) and not isinstance(value, bool) and value >= 0 else 2


FINAL_STATUSES = ('MERGED', 'VERIFYING', 'VERIFIED_TEST', 'PROD', 'DONE', 'CANCELLED')
LIVE_RUN_STATES = ('preparing', 'sending', 'started')


def recorded_run_state(ws, run):
    """None when a recorded run has ended by fact, else 'live' or 'unavailable' (never taken for an end). The
    registry keeps state `started` after the end, so the exit file and the process identity decide (#78)."""
    import autonomy
    if run.get('state') not in LIVE_RUN_STATES or not run.get('process') or autonomy.run_finished(ws, run):
        return None
    state = autonomy.process_observation(run['process'])['state']
    if state == 'exited' and run.get('launched_by') == 'autonomy' and autonomy.group_alive(run['process']['pid']):
        return 'live'  # The wrapper is gone, the CLI it started still works in the directory.
    return None if state == 'exited' else state


def prune_candidates(ws, report):
    """(remove, keep): worktrees of this program's packages that can go, and the ones kept with the reason.
    A worktree goes only when its package is merged or closed, no recorded run of it is live, it has no
    uncommitted change and its HEAD is on the package's remote branch or on the base. Otherwise it stays."""
    path = ws.root / 'orchestration' / 'sessions.json'
    try:
        data = json.loads(path.read_text(encoding='utf-8')) if path.is_file() else {}
    except (OSError, ValueError):
        data = {}
    rows = ws.wp_rows()
    repos = repos_by_id(ws)
    remove, keep = [], []
    for entry in report:
        wp = entry.get('wp')
        repo = repos.get(entry.get('repo'))
        if 'error' in entry or not wp or wp == '—' or repo is None or Path(entry['path']).resolve() == repo.local.resolve():
            continue
        status = rows.get(wp, {}).get('status')
        reason = None
        if status not in FINAL_STATUSES:
            reason = f'{wp} is {status}'
        if not reason:
            for collection in ('launches', 'reviews'):
                run = (data.get(collection) or {}).get(wp) or {}
                state = recorded_run_state(ws, run)
                if state:
                    reason = f'a recorded {collection.removesuffix("es") if collection == "launches" else "review"} process of {wp} ' + (
                        'is live' if state == 'live' else 'cannot be observed: check it, then autonomy stop')
        if not reason and entry.get('dirty') is not False:
            reason = 'uncommitted changes' if entry.get('dirty') else 'status unknown'
        if not reason:
            head = streams.git(entry['path'], 'rev-parse', 'HEAD').stdout.strip()
            targets = [f'origin/{entry.get("branch")}', streams.base_ref(repo)]
            if not any(streams.git(repo.local, 'merge-base', '--is-ancestor', head, t).returncode == 0
                       for t in targets if t):
                reason = f'HEAD {head[:10]} is on neither origin/{entry.get("branch")} nor the base: save a patch first'
        (keep if reason else remove).append({**entry, 'reason': reason or f'{wp} {status}, clean, HEAD published'})
    return remove, keep


def stale_review_clones(ws, hours=24):
    """Clones that autonomy review runs of this program left in the runtime directory, older than hours."""
    path = ws.root / 'orchestration' / 'sessions.json'
    try:
        data = json.loads(path.read_text(encoding='utf-8')) if path.is_file() else {}
    except (OSError, ValueError):
        return []
    ours = {run.get('request_id'): run for run in [*(data.get('reviews') or {}).values(), *(data.get('retired_reviews') or [])]
            if isinstance(run, dict)}
    root = state_io.runtime_dir() / 'review-clones'
    found = []
    if root.is_dir():
        for clone in sorted(root.iterdir()):
            run = ours.get(clone.name)
            if run is None or (time.time() - clone.stat().st_mtime) < hours * 3600:
                continue
            if recorded_run_state(ws, run):
                continue
            found.append(clone)
    return found


def cmd_worktrees(args):
    ws = Workspace(find_workspace(args.workspace))
    repos, modules, _ = ws.streams()
    seen = {m.repo.key: m.repo for m in modules.values()}
    seen.update({r.key: r for r in repos.values()})
    branches = {}
    for wp, r in ws.wp_rows().items():
        try:
            _, _, meta = wp_context(ws, wp)
        except OrchError:
            continue
        if meta['branch']:
            branches[meta['branch']] = wp
    report = []
    for repo in seen.values():
        if not repo.local.is_dir():
            report.append({'repo': repo.id, 'error': f'not found: {repo.path}'})
            continue
        for entry in streams.worktrees(repo):
            entry = {'repo': repo.id, **entry}
            entry['wp'] = branches.get(entry.get('branch'), '—')
            report.append(entry)
    if getattr(args, 'prune', False):
        remove, keep = prune_candidates(ws, report)
        clones = stale_review_clones(ws)
        if args.json:
            print(json.dumps({'remove': remove, 'keep': keep, 'review_clones': [str(c) for c in clones],
                              'applied': bool(args.apply)}, ensure_ascii=False, indent=2))
        for e in remove:
            if args.apply:
                result = streams.git(repos_by_id(ws)[e['repo']].local, 'worktree', 'remove', e['path'])
                outcome = 'removed' if result.returncode == 0 else 'kept: ' + (result.stderr.strip() or 'git refused')
                if result.returncode == 0:
                    ws.journal(f'{e["wp"]}: worktree removed {e["path"]}', wp=e['wp'], evidence=e['reason'])
            else:
                outcome = 'would remove'
            if not args.json:
                print(f'{outcome} | {e["repo"]} | {e["wp"]} | {e["path"]} | {e["reason"]}')
        for clone in clones:
            if args.apply:
                shutil.rmtree(clone)
            if not args.json:
                print(f'{"removed" if args.apply else "would remove"} | review clone | {clone}')
        if not args.json:
            for e in keep:
                print(f'kept | {e["repo"]} | {e["wp"]} | {e["path"]} | {e["reason"]}')
            if not args.apply and (remove or clones):
                print('run orch.py worktrees --prune --apply to remove them (git worktree remove, never --force)')
        return 0
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return 0
    for e in report:
        if 'error' in e:
            print(f'{e["repo"]}: {e["error"]}')
            continue
        dirty = {True: 'dirty', False: 'clean', None: '?'}[e.get('dirty')]
        print(f'{e["repo"]} | {e.get("branch", "?")} | {dirty} | ahead {e.get("ahead", "?")} '
              f'behind {e.get("behind", "?")} | {e["wp"]} | {e["path"]}')
    return 0


def cmd_ready(args):
    """Packages whose branch is on origin: READY candidates when messages cannot arrive."""
    ws = Workspace(find_workspace(args.workspace))
    report = []
    for wp, r in ws.wp_rows().items():
        if r['status'] not in ('DISPATCHING', 'IN_PROGRESS', 'REVISE'):
            continue
        try:
            _, module, meta = wp_context(ws, wp)
        except OrchError:
            continue
        entry = {'wp': wp, 'status': r['status'], 'branch': meta['branch'], 'sha': None, 'pr': None,
                 'note': None}
        if meta['branch'] and module.repo.local.is_dir():
            heads = streams.git(module.repo.local, 'ls-remote', '--heads', 'origin', meta['branch'])
            if heads.returncode == 0 and heads.stdout.strip():
                entry['sha'] = heads.stdout.split()[0][:12]
                name = streams.origin_name(module.repo)
                if name and shutil_which('gh'):
                    prs = subprocess.run(['gh', 'pr', 'list', '--repo', name, '--head', meta['branch'],
                                          '--state', 'open', '--json', 'url,body'],
                                         encoding='utf-8', errors='replace', capture_output=True)
                    try:
                        found = json.loads(prs.stdout or '[]')
                    except ValueError:
                        found = []
                    with_id = [pr['url'] for pr in found if wp in (pr.get('body') or '')]
                    entry['pr'] = with_id[0] if with_id else None
                    if found and not with_id:
                        entry['note'] = 'open PR without the package id in its body'
        elif meta['branch']:
            entry['note'] = f'repository {module.repo.path} is not available locally'

        report.append(entry)
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return 0
    for e in report:
        if e['sha']:
            where = e['pr'] or e['note'] or ('find the open PR by head branch with the package id in its body '
                                             '(gh, or the session GitHub tools)')
            print(f'{e["wp"]}: branch {e["branch"]} pushed at {e["sha"]} -> {where}')
        elif e['note']:
            print(f'{e["wp"]}: {e["note"]}; ask the owner for the PR link')
        else:
            print(f'{e["wp"]}: no pushed branch {e["branch"] or "?"} yet ({e["status"]})')
    if not report:
        print('ready: no dispatched packages')
    return 0


def shutil_which(name):
    """Find a CLI; ORCH_NO_GH=1 hides gh (offline checks, deterministic tests)."""
    import shutil
    if name == 'gh' and os.environ.get('ORCH_NO_GH') == '1':
        return None
    return shutil.which(name)


TERMINAL = ('DONE',)
PR_EVIDENCE = re.compile(r'/pull/\d+|list_pull_requests|search_pull_requests|gh pr (list|view)', re.I)


def is_terminal(status):
    return status in TERMINAL or status.startswith('CANCELLED (')


def section(text, headings):
    """Body of the first '## <heading>' found, up to the next '## '."""
    for heading in headings:
        match = re.search(r'(?m)^## ' + re.escape(heading) + r'[^\n]*\n(.*?)(?=^## |\Z)', text, re.S)
        if match:
            return match.group(1).strip()
    return ''


def completion_condition(ws):
    """(goal section, condition text or None when missing or still a template placeholder)."""
    plan = (ws.root / 'PLAN.md').read_text(encoding='utf-8') if (ws.root / 'PLAN.md').is_file() else ''
    goal = section(plan, ('Goal and completion condition', 'Цель и условие завершения', 'Goal', 'Цель'))
    # A note may stand before the colon, and the facts may follow as a list (#77).
    match = re.search(r'(?:Completion condition|Условие завершения)[*_ \t]*(?:\([^)\n]*\))?[*_ \t]*:[*_]*[ \t]*(.*)', goal)
    condition = (match.group(1).strip() or goal[match.end():].strip().split('\n\n', 1)[0].strip()) if match else None
    condition = condition or None
    if condition and condition.startswith('<'):
        condition = None
    return goal, condition


def close_blockers(ws, prs_verified=None):
    """(blockers, verified, sessions): blockers by fact; verified lists what only --prs-verified clears."""
    blockers, unverified = [], []
    rows = ws.wp_rows()
    for wp, r in rows.items():
        if not is_terminal(r['status']):
            blockers.append(f'{wp} is {r["status"]}: finish it (DONE after verification) or cancel it with a reason')
    gh = shutil_which('gh')
    for wp, r in rows.items():
        try:
            _, module, meta = wp_context(ws, wp)
        except OrchError as error:
            unverified.append(f'{wp}: {error}')
            continue
        branch = meta['branch']
        url = pr_url(r['pr'], module.repo)
        if url and gh:
            state = subprocess.run(['gh', 'pr', 'view', url, '--json', 'state', '-q', '.state'], encoding='utf-8',
                                   errors='replace', capture_output=True)
            if state.returncode:
                unverified.append(f'{wp}: cannot read {url} with gh')
            elif state.stdout.strip() == 'OPEN':
                blockers.append(f'{wp}: PR {url} is open')
        elif url:
            unverified.append(f'{wp}: recorded PR {url} cannot be checked here (no gh)')
        if not branch:
            continue
        if not module.repo.local.is_dir():
            unverified.append(f'{wp}: repository {module.repo.path} is not available here to check {branch}')
            continue
        name = streams.origin_name(module.repo)
        if name and gh:
            prs = subprocess.run(['gh', 'pr', 'list', '--repo', name, '--head', branch, '--state', 'open',
                                  '--json', 'url', '-q', '.[].url'], encoding='utf-8', errors='replace',
                                 capture_output=True)
            if prs.returncode:
                unverified.append(f'{wp}: cannot list PRs of {branch} with gh')
            elif prs.stdout.strip():
                blockers.append(f'{wp}: open PR {prs.stdout.split()[0]} for {branch}')
            continue
        heads = streams.git(module.repo.local, 'ls-remote', '--heads', 'origin', branch)
        if heads.returncode:
            unverified.append(f'{wp}: git ls-remote failed for {branch}')
        elif heads.stdout.strip():
            unverified.append(f'{wp}: branch {branch} is still on origin and its PRs cannot be listed here')
    if unverified and not prs_verified:
        blockers.extend(f'{u}; verify with the session GitHub tools (list_pull_requests head=<branch> state=open) '
                        'or a PR URL from the owner, then pass --prs-verified "<evidence>"' for u in unverified)
    for lock in locks(ws):
        blockers.append(f'lock {lock["lock"]} is still in the lock table (holder {lock["holder"]}, waiting '
                        f'{lock["waiting"]}): release it or clear its queue')
    if ws.has_table(ws.status, 'merge'):
        for q in ws.table(ws.status, 'merge')[2]:
            if q['status'] == 'queued':
                blockers.append(f'{q["wp"]} is still queued for merge')
    for item in open_owner_items(ws):
        blockers.append(f'{item["id"]} is open: close it with a verified fact, drop it, or carry it to the backlog '
                        f'(orch.py owner carry {item["id"]} "<reason>")')
    _, modules, _ = ws.streams()
    sessions = sorted({r['session'] for r in rows.values() if r['session'] not in ('', '—')} |
                      {m.session for m in modules.values()})
    return blockers, (unverified if prs_verified else []), sessions


def workspace_dirty(ws):
    return bool(git(ws.root, 'status', '--porcelain', '--', '.', check=False).stdout.strip())


def cmd_close(args):
    ws = Workspace(find_workspace(args.workspace))
    state_version = runtime_commands.state_version(ws)
    in_git = streams.git_toplevel(ws.root) is not None
    if ws.closed:
        if args.apply and in_git and workspace_dirty(ws):
            print('program is closed but not committed yet: finishing the commit and the archive')
            finish_close(ws, args)
            return 0
        print(f'program {ws.config.get("program")} is already closed')
        return 0
    if args.prs_verified and not PR_EVIDENCE.search(args.prs_verified):
        raise OrchError('--prs-verified needs concrete evidence: a PR URL with its state (closed/merged), or the '
                        'output of list_pull_requests / gh pr list for the branch with state=open')
    goal, condition = completion_condition(ws)
    if not condition and not args.goal_confirmed:
        raise OrchError('PLAN.md has no filled completion condition ("Completion condition: ..." in "Goal and '
                        'completion condition"); fill it, or pass --goal-confirmed "<evidence the goal is reached>"')
    blockers, verified, sessions = close_blockers(ws, args.prs_verified)
    for item in verified:
        print(f'note: {item}; verified: {args.prs_verified}')
    if blockers:
        for blocker in blockers:
            print(f'close blocked: {blocker}', file=sys.stderr)
        return 1
    print('close check: no blockers')
    print('module sessions to close: ' + (', '.join(sessions) or 'none'))
    try:
        repos, modules, _ = ws.streams()
        report = []
        for repo in {m.repo.key: m.repo for m in modules.values() if not m.cloud}.values():
            if repo.local.is_dir():
                branches = {}
                for wp_ in ws.wp_rows():
                    try:
                        branches[wp_context(ws, wp_)[2]['branch']] = wp_
                    except OrchError:
                        pass
                report += [{'repo': repo.id, **e, 'wp': branches.get(e.get('branch'), '—')} for e in streams.worktrees(repo)]
        removable = prune_candidates(ws, report)[0]
        if removable or stale_review_clones(ws):
            print(f'cleanup candidates: {len(removable)} worktrees, {len(stale_review_clones(ws))} review clones '
                  '(orch.py worktrees --prune lists them; nothing is removed by close)')
    except (OrchError, OSError, streams.StreamError) as error:
        print(f'cleanup candidates: not listed ({error})')
    candidates = backlog_candidates(ws)
    print(f'backlog candidates: {len(candidates)}' + (' (close --apply carries them to backlog.md)' if candidates else ''))
    for origin, item in candidates[:20]:
        print(f'- {item} (from {origin})')
    if args.check:
        return 0
    # Everything the commit and the archive need is checked before anything changes.
    if in_git and not args.no_commit:
        errors = lint(ws)
        if errors:
            raise OrchError('lint failed; nothing changed: ' + '; '.join(errors))
        commit_preconditions(ws)
    with state_io.transaction(ws.root):
        if runtime_commands.state_version(ws) != state_version:
            raise OrchError("program state changed during external checks; retry from current files")
        for origin, item in candidates:
            add_backlog(ws, item, origin, 'collected at close')
        rows = ws.wp_rows()
        date = dt.datetime.now(dt.timezone.utc).strftime('%Y%m%d')
        plan = (ws.root / 'PLAN.md').read_text(encoding='utf-8') if (ws.root / 'PLAN.md').is_file() else ''
        risks = section(plan, ('Risks', 'Риски')) or '—'
        delivered = ledger_rows(ws)
        placeholder = {'en': '<release or merge commit>', 'ru': '<релиз или merge-коммит>'}[ws.lang]

        def version(wp):
            found = [x for x in delivered if x['wp'] == wp]
            if not found:
                return placeholder
            last = found[-1]
            return '; '.join(filter(None, [f'merge {last["merge_sha"]}' if last['merge_sha'] not in ('—', '') else '',
                                           f'prod {last["prod_verify"]}' if last['prod_verify'] not in ('—', '') else '']))\
                or placeholder
        packages = '\n'.join(row([wp, r['module'], r['title'], r['status'], r['pr'], version(wp)])
                             for wp, r in sorted(rows.items()))
        releases = ledger_rows(ws, 'releases')
        deliveries = ({'en': 'none: the owner delivered', 'ru': 'нет: доставлял владелец'}[ws.lang]
                      if not delivered and not releases else
                      '\n'.join([f'[release/deliveries.md](../release/deliveries.md): {len(delivered)} / {len(releases)}', '']
                                + [f'- {x["date"]} {x["sheet"]} {x["repo"]}: {x["promote"]} -> {x["prod_sha"]}, '
                                   f'{x["prod_verify"]}' + (f', {x["rollback"]}' if x['rollback'] not in ('—', '') else '')
                                   for x in releases]))
        decisions = '\n'.join(f'- {r["id"]} ({r["date"]}): {r["text"]}' for r in ws.table(ws.decisions, 'decisions')[2]
                              if r['id'].startswith('D-')) or '—'
        backlog_path = ws.root / 'backlog.md'
        backlog = ('\n'.join(f'- {r["id"]}: {r["item"]} (from {r["origin"]}; {r["reason"]})'
                             for r in ws.table(backlog_path, 'backlog')[2]) if backlog_path.is_file() else '') or '—'
        checks = []
        if verified:
            checks.append(f'PRs without gh: {"; ".join(verified)} - evidence: {args.prs_verified}')
        if not condition:
            checks.append(f'completion condition not written in PLAN.md; goal confirmed by: {args.goal_confirmed}')
        name = f'closeout-{date}.md'
        report = ws.root / 'reports' / name
        template = (TEMPLATES / ws.lang / 'closeout.md').read_text(encoding='utf-8')
        safe_edit.create(report, fill(template, {
            'PROGRAM_TITLE': ws.config.get('title') or ws.config.get('program'), 'PROGRAM': ws.config.get('program'),
            'DATE': today(), 'GOAL': goal or '—', 'SUMMARY': args.summary or '<result against the completion condition>',
            'PACKAGES': packages or '| — | — | — | — | — | — |', 'DECISIONS': decisions, 'BACKLOG': backlog,
            'RISKS': risks, 'DELIVERIES': deliveries, 'SESSIONS': ', '.join(sessions) or '—', 'CHECKS': '\n'.join(f'- {c}' for c in checks) or '—'}))
        set_state(ws, 'closed')
        status_text = ws.status.read_text(encoding='utf-8')
        first = status_text.split('\n', 1)[0]
        banner = {'en': f'> **Closed {today()}.** Closeout: [reports/{name}](reports/{name}). A new goal is a new program.',
                  'ru': f'> **Закрыта {today()}.** Итог: [reports/{name}](reports/{name}). Новая цель — новая программа.'}
        safe_edit.replace_once(ws.status, first + '\n', first + '\n\n' + banner[ws.lang] + '\n')
        if verified:
            ws.journal('PRs verified without gh: ' + '; '.join(verified), evidence=args.prs_verified)
        if not condition:
            ws.journal('completion condition confirmed without PLAN.md text', evidence=args.goal_confirmed)
        ws.journal('program closed', evidence=f'reports/{name}')
        print(f'closeout: {report}')
    if in_git and not args.no_commit:
        finish_close(ws, args)
    return 0


def finish_close(ws, args):
    """Commit the closeout, then the in-repo archive items (tied to that commit) or the archive move."""
    ws = Workspace(ws.root)
    program = ws.config.get('program')
    branch = commit_preconditions(ws)
    push = ws.config.get('push_after_milestone')
    git(ws.root, 'add', '-A', '--', '.')
    git(ws.root, 'commit', '-q', '-m', f'{program}: close program', '--', '.')
    sha = git(ws.root, 'rev-parse', 'HEAD').stdout.strip()
    print(f'commit: {sha[:10]}')
    if push and not push_branch(ws, ws.root, branch):
        raise OrchError('push failed after closing; fix the remote and run close --apply again')
    if ws.in_repo:
        archive_items(ws, sha)
        git(ws.root, 'add', '-A', '--', '.')
        git(ws.root, 'commit', '-q', '-m', f'{program}: archive steps for the owner', '--', '.')
        if push:
            push_branch(ws, ws.root, branch)
        return
    top = streams.git_toplevel(ws.root)
    if top == ws.root.resolve():
        print(f'note: the workspace is the root of its repository; archive it yourself (it stays at {ws.root})')
        return
    if ws.root.parent.name == '_archive':
        return
    target = ws.root.parent / '_archive' / ws.root.name
    if target.exists():
        print(f'note: {target} exists; the workspace stays at {ws.root}')
        return
    target.parent.mkdir(parents=True, exist_ok=True)
    moved = streams.git(ws.root.parent, 'mv', str(ws.root), str(target))
    if moved.returncode:
        raise OrchError(f'git mv to the archive failed: {moved.stderr.strip()}')
    streams.git(target, 'commit', '-q', '-m', f'{program}: archive workspace', '--', str(ws.root), str(target))
    print(f'archived: {target}')
    print(f'closeout now: {target / "reports"}')
    if push:
        push_branch(ws, target, branch)


def archive_items(ws, sha):
    """In-repo archive steps for the owner, tied to the closeout commit; the plugin never runs them."""
    program, branch = ws.config.get('program'), ws.workspace_branch
    tag = f'orch-{program}-closed-{today().replace("-", "")}'
    command = f'git push origin {sha}:refs/tags/{tag} && git push origin --delete {branch}'
    cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='R', where='reports/closeout',
                                 allow_closed=True,
                                 text=f'Archive the workspace branch (from any clone of the repository): {command} ; '
                                      f'expected: tag {tag} on origin at {sha[:10]}, branch {branch} deleted'))
    cmd_owner(argparse.Namespace(workspace=str(ws.root), action='add', target='P', where='reports/closeout',
                                 allow_closed=True,
                                 text='Keep the workspace as history in docs/ of the base branch through a PR? '
                                      '(a) yes, one PR copying the workspace (b) no, the tag is enough ; '
                                      'recommendation: (b)'))


def set_state(ws, state):
    config = ws.root / 'orch.yaml'
    text = config.read_text(encoding='utf-8')
    current = re.search(r'(?m)^state: .*$', text)
    if current:
        safe_edit.replace_once(config, current.group(0) + '\n', f'state: {state}\n')
    else:
        program_line = re.search(r'(?m)^program: .*$', text).group(0)
        safe_edit.replace_once(config, program_line + '\n', f'{program_line}\nstate: {state}\n')


def cmd_reopen(args):
    ws = Workspace(find_workspace(args.workspace))
    if not ws.closed:
        raise OrchError(f'program {ws.config.get("program")} is not closed')
    set_state(ws, 'active')
    text = ws.status.read_text(encoding='utf-8')
    banner = re.search(r'(?m)^> \*\*(Closed|Закрыта) [^\n]*\n', text)
    if banner:
        note = {'en': f'> Reopened {today()}: {cell(args.reason)}\n', 'ru': f'> Открыта снова {today()}: {cell(args.reason)}\n'}
        safe_edit.replace_once(ws.status, banner.group(0), banner.group(0) + note[ws.lang])
    ws.journal(f'program reopened: {args.reason}', evidence='orch.py reopen')
    print(f'program {ws.config.get("program")} reopened')
    if ws.root.parent.name == '_archive':
        print(f'note: the workspace is in the archive; to move it back: git mv {ws.root} '
              f'{ws.root.parent.parent / ws.root.name}')
    return 0


def build_parser():
    parser = argparse.ArgumentParser(prog='orch.py', description=__doc__.split('\n\n')[0])
    parser.add_argument('--workspace', help='workspace directory (contains orch.yaml)')
    # Also accepted after the subcommand; SUPPRESS keeps the global value when absent.
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument('--workspace', default=argparse.SUPPRESS,
                        help='workspace directory (contains orch.yaml)')
    sub = parser.add_subparsers(dest='command', required=True)

    p = sub.add_parser('init', parents=[common], help='create a program workspace')
    p.add_argument('program')
    p.add_argument('--dir', help='workspace directory (default: features/<program>)')
    p.add_argument('--title')
    p.add_argument('--tag')
    p.add_argument('--lang', choices=LANGUAGES, required=True,
                   help="owner's language for owner-facing files; ask the owner")
    p.add_argument('--module', action='append', metavar='ID=REPO[@BASE]',
                   help='module that is a whole repository (0.1.0 form)')
    p.add_argument('--repo', action='append', metavar='ID=PATH[@BASE]',
                   help='repository shared by several modules')
    p.add_argument('--area', action='append', metavar='ID=REPO_ID:GLOB[,GLOB]',
                   help='module that is an area (section) of a --repo')
    p.add_argument('--domain', action='append', metavar='ID=REPO_ID:GLOB[,GLOB]',
                   help='module that is a domain of a --repo')
    p.add_argument('--in-repo', metavar='REPO_ID',
                   help='workspace inside this repository on branch orch/<program>, in a deploy-ignored '
                        'directory (session kind still comes from --sessions)')
    p.add_argument('--base', help='base branch of the --in-repo repository (default: origin HEAD)')
    p.add_argument('--sessions', choices=('local', 'cloud'),
                   help='required, the owner\'s explicit choice: module sessions run locally (recommended) or in the cloud')
    p.add_argument('--client', choices=('claude', 'codex'), default='claude')
    p.add_argument('--continuation', choices=('auto', 'manual'), help='owner choice after plan approval')
    p.add_argument('--show-settings', action='store_true', help='print every setting with its default, create nothing')
    p.add_argument('--confirm-setup', metavar='ANSWER', help='required: the owner\'s answer to the shown settings')
    p.add_argument('--delivery', action='append', metavar='LEVEL=owner|orchestrator',
                   help='who does merge, stand, prod, prod_migrations (or all); default: the orchestrator')
    p.add_argument('--max-rounds', type=int, help='review rounds of one package (default 3)')
    p.add_argument('--fix-if-likely', action='append', metavar='medium|low=LIKELIHOOD|never',
                   help='fix findings of this impact from this likelihood on (default very_high)')
    p.add_argument('--deferred', choices=('backlog', 'ask'), help='the other findings (default backlog)')
    p.add_argument('--on-limit', choices=('backlog', 'ask'), help='findings left after the last round (default backlog)')
    p.add_argument('--workspace-push', choices=('owner', 'orchestrator'), help='who pushes program milestones')
    p.add_argument('--workspace-remote', help='existing Git remote for the program workspace')
    p.add_argument('--yolo', action='store_true', help='explicit owner choice of full access for local Codex and allowed workers')
    p.add_argument('--agent-cli', choices=('codex', 'claude'), action='append', help='allowed worker CLI, repeat for both')
    p.add_argument('--implement-cli', choices=('codex', 'claude'))
    p.add_argument('--review-cli', choices=('codex', 'claude'))
    p.add_argument('--claude-permission-mode', choices=('auto', 'acceptEdits', 'default', 'dontAsk'))
    p.add_argument('--approval-policy', choices=('on-request', 'never', 'untrusted', 'on-failure'))
    p.add_argument('--sandbox-mode', choices=('read-only', 'workspace-write', 'danger-full-access'))
    p.add_argument('--cloud-environment', '--cloud-env', dest='cloud_environment', metavar='NAME',
                   help='name of the owner\'s cloud environment, required with --sessions cloud (no variable values)')
    p.add_argument('--shell', choices=session_settings.SHELLS,
                   help='shell of the start commands (asked on Windows; default bash)')
    p.add_argument('--permission-mode', choices=session_settings.PERMISSION_MODES,
                   help='required, the owner\'s explicit choice: permission mode of the sessions (auto recommended)')
    p.add_argument('--deploy-override', metavar='D-n',
                   help='owner decision that accepts an unverifiable deploy check or an unsafe --dir')
    p.set_defaults(func=cmd_init)

    p = sub.add_parser('new-wp', parents=[common], help='create a work package')
    p.add_argument('module')
    p.add_argument('slug')
    p.add_argument('--title')
    p.add_argument('--request-id', help='stable allocator request key for retry')
    p.set_defaults(func=cmd_new_wp)

    p = sub.add_parser('set', parents=[common], help='edit one cell of a WP row')
    p.add_argument('wp')
    p.add_argument('column', help=', '.join(SETTABLE))
    p.add_argument('text')
    p.add_argument('--evidence', help='journal evidence for a status change')
    p.set_defaults(func=cmd_set)

    p = sub.add_parser('model', parents=[common], help='set the implementer model, effort and reason of a package')
    p.add_argument('wp')
    p.add_argument('model', help='sonnet | opus | fable | haiku | opusplan | claude-...')
    p.add_argument('--effort', help='low | medium | high | xhigh | max')
    p.add_argument('--reason', required=True, help='one line: why this model')
    p.set_defaults(func=cmd_model)

    p = sub.add_parser('cloud-env', parents=[common], help='record the owner\'s cloud environment name')
    p.add_argument('name')
    p.add_argument('--module', help='only for this module')
    p.set_defaults(func=cmd_cloud_env)

    p = sub.add_parser('journal', parents=[common], help='add a journal line on top')
    p.add_argument('event')
    p.add_argument('--wp')
    p.add_argument('--evidence')
    p.set_defaults(func=cmd_journal)

    p = sub.add_parser('owner', parents=[common], help='owner queue: add, close, drop')
    p.add_argument('action', choices=('add', 'close', 'drop', 'carry'))
    p.add_argument('target', help='R|P for add; item id for close/drop/carry')
    p.add_argument('text')
    p.add_argument('--where', help='where the item is described')
    p.set_defaults(func=cmd_owner)

    p = sub.add_parser('queue', parents=[common], help='open owner items')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_queue)

    p = sub.add_parser('decide', parents=[common], help='append D-n, A-n or Q-n to decisions.md')
    p.add_argument('kind', help='D, A or Q')
    p.add_argument('text', nargs='?')
    p.add_argument('--file', help='read the text from a file (newlines become spaces)')
    p.add_argument('--source')
    p.add_argument('--closes', help='owner question P-n answered by this decision')
    p.add_argument('--question', help='customer question CQ-n (customer-questions.md) answered by this decision')
    p.set_defaults(func=cmd_decide)

    p = sub.add_parser('lint', parents=[common], help='workspace integrity checks')
    p.set_defaults(func=cmd_lint)

    p = sub.add_parser('commit', parents=[common], help='lint, commit the workspace, push if configured')
    p.add_argument('message')
    p.add_argument('--no-push', action='store_true')
    p.set_defaults(func=cmd_commit)

    p = sub.add_parser('dispatch', parents=[common], help='check, take locks, print the start command')
    p.add_argument('wp')
    p.add_argument('--live', action='store_true', help='print a TASK line for a live session')
    p.add_argument('--dry-run', action='store_true', help='only check; change nothing')
    p.add_argument('--inline', action='store_true',
                   help='cloud module: append the whole package text to the prompt')
    p.add_argument('--no-settings', action='store_true',
                   help='local module: start command without --settings (the pre-0.6.0 form)')
    p.add_argument('--json', action='store_true', help='structured Codex assignment/delivery result')
    p.add_argument('--owner-launch', action='store_true', help='reserve a slot and print a new owner-launched terminal command')
    p.add_argument('--cli', choices=('codex', 'claude'), help='autonomous executor provider')
    p.add_argument('--model', help='autonomous executor model on the selected provider')
    p.add_argument('--effort', help='autonomous executor reasoning effort')
    p.add_argument('--reason', help='why this provider/model/effort fits this assignment')
    p.add_argument('--coordinator'); p.add_argument('--generation', type=int)
    p.set_defaults(func=cmd_dispatch)

    p = sub.add_parser('verify', parents=[common], help='verify a package, or verify finalize WP after the live scenario')
    p.add_argument('wp', nargs='?')
    p.add_argument('final_wp', nargs='?')
    p.add_argument('--report')
    p.add_argument('--verdict', choices=('PASS', 'FAIL', 'WAIT'))
    p.add_argument('--env', choices=verification.ENVS)
    p.add_argument('--sha', help='expected deployed SHA (default: the merge commit of the package PR, through gh)')
    p.add_argument('--expect-version', help='package version the version_url may serve instead of the SHA')
    p.add_argument('--dry-run', action='store_true', help='print the plan; run nothing, write nothing')
    p.add_argument('--list', action='store_true', help='packages waiting for verification')
    p.set_defaults(func=cmd_verify)

    p = sub.add_parser('report', parents=[common], help='anonymized report of a plugin defect; Issue on confirmation')
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--check', action='store_true', help='collect facts, anonymize, write bugs/PLUGIN-BUG-n.md')
    mode.add_argument('--apply', action='store_true', help='search duplicates, then comment or create the Issue')
    mode.add_argument('--status', action='store_true', help='recorded plugin defects and a newer plugin version')
    mode.add_argument('--security', action='store_true', help='a security problem: never a public Issue')
    p.add_argument('--command', help='the command that failed')
    p.add_argument('--log', help='file with its output (first 30 lines are used)')
    p.add_argument('--title', help='short title (default: the first error line)')
    p.add_argument('--expected-actual', help='expected and actual behaviour, one or two sentences')
    p.add_argument('--workaround', help='the workaround used, if any')
    p.add_argument('--id', help='record to send (default: the latest not sent)')
    p.add_argument('--confirmed', action='store_true', help='the owner explicitly said yes to publishing')
    p.set_defaults(func=cmd_report)

    p = sub.add_parser('review-finish', parents=[common],
                       help='close a review round from the reviewer result: decision, sections, status')
    p.add_argument('wp')
    p.add_argument('--round', type=int, help='checked against the counted round; omit it')
    p.add_argument('--sha', required=True, help='full SHA of the reviewed head (must be the PR head)')
    p.add_argument('--reclassify', action='append', metavar='F-n=SEVERITY/LIKELIHOOD',
                   help='correct a rating; needs --reason, the reviewer rating stays recorded')
    p.add_argument('--reason', help='for --reclassify: the fact the reviewer missed')
    p.add_argument('--from', dest='from_file', required=True, help='the reviewer result (first line ACCEPTED|REVISE)')
    p.add_argument('--report', help='the round report (default: reports/<wp>-review-<date>[-rN].md)')
    p.set_defaults(func=cmd_review_finish)
    review_policy.add_parsers(sub, common)

    p = sub.add_parser('revisions', parents=[common], help='owner revision items: import, set, summary')
    p.add_argument('action', choices=('import', 'set', 'summary'))
    p.add_argument('target', nargs='?', help='import: the owner document; set: the item V-n')
    p.add_argument('--source', help='import: where the document came from')
    p.add_argument('--wp')
    p.add_argument('--status', help='open | in-progress | done | rejected')
    p.add_argument('--class', dest='cls', help='class of the cause (layout, data, behaviour, ...)')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_revisions)

    p = sub.add_parser('scope', parents=[common], help='widen a package\'s allowed paths by an owner decision')
    p.add_argument('action', choices=('add',))
    p.add_argument('wp')
    p.add_argument('path')
    p.add_argument('--decision', required=True)
    p.set_defaults(func=cmd_scope)

    p = sub.add_parser('answer', parents=[common], help='answer an executor question by a decision D-n')
    p.add_argument('wp')
    p.add_argument('--decision', required=True)
    p.add_argument('--text', help='the answer beyond the decision text')
    p.set_defaults(func=cmd_answer)

    p = sub.add_parser('ledger', parents=[common], help='merge ledger fragments into the shared ledgers (one commit)')
    p.add_argument('action', choices=('apply',))
    p.add_argument('--repo', required=True)
    p.add_argument('--worktree', required=True, help='a clean worktree of the repository, on the branch to commit to')
    p.add_argument('--wp', required=True, help='the package holding the locks of the ledger paths')
    p.set_defaults(func=cmd_ledger)

    p = sub.add_parser('accept', parents=[common], help='ACCEPTED at the reviewed revision (deliver merges this SHA)')
    p.add_argument('wp')
    p.add_argument('sha')
    p.add_argument('--report', required=True, help='the review report of this revision')
    p.set_defaults(func=cmd_accept)

    p = sub.add_parser('delivery', parents=[common], help='delivery levels: show, or set one (by an owner decision)')
    p.add_argument('action', choices=('show', 'set', 'reconcile'))
    p.add_argument('level', nargs='?')
    p.add_argument('value', nargs='?')
    p.add_argument('--decision', help='the owner decision D-n that hands the level to the orchestrator')
    p.set_defaults(func=cmd_delivery)

    for action in ('hold', 'unhold'):
        p = sub.add_parser(action, parents=[common], help=f'{action} trusted delivery')
        p.add_argument('reason')
        p.set_defaults(func=cmd_hold, action=action)

    p = sub.add_parser('deliver', parents=[common], help='trusted delivery: gates, merge, stand, verify')
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--check', action='store_true', help='gates G1-G10 only')
    mode.add_argument('--apply', action='store_true', help='merge, stand and verification when every gate is green')
    p.add_argument('wp', nargs='?')
    p.add_argument('--after-failure', metavar='D-n', help='owner decision to continue the queue after a failure')
    p.add_argument('--json', action='store_true', help='gates, facts and next commands as JSON')
    p.add_argument('--batch', metavar='WP,WP', help='an owner-approved batch: merges in order, one stand deploy')
    p.add_argument('--decision', metavar='D-n', help='the owner decision for --batch')
    p.set_defaults(func=cmd_deliver)

    p = sub.add_parser('release', parents=[common], help='production release: sheet, gates P1-P7, promote, verify')
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--plan', action='store_true', help='write the release sheet of the VERIFIED_TEST packages')
    mode.add_argument('--check', action='store_true', help='gates P1-P7 of a sheet only')
    mode.add_argument('--apply', action='store_true', help='promote, prod deploy run and verification (all green)')
    p.add_argument('sheet', nargs='?', help='release sheet (default: the newest one not on prod yet)')
    p.set_defaults(func=cmd_release)

    p = sub.add_parser('settings', parents=[common],
                       help='write orchestration/settings/<name>.json for session start commands')
    p.add_argument('target', help='module id, all, or orchestrator')
    p.set_defaults(func=cmd_settings)

    p = sub.add_parser('ready', parents=[common], help='pushed branches of dispatched packages (READY by branch)')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_ready)

    p = sub.add_parser('overlap', parents=[common], help='path overlaps and repository checks (read-only)')
    p.add_argument('--planned', action='store_true', help='declared paths only, no git')
    p.add_argument('--no-checks', action='store_true', help='skip repository checks')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_overlap)

    p = sub.add_parser('lock', parents=[common], help='locks on shared paths and resources')
    p.add_argument('action', choices=('acquire', 'release', 'cancel', 'list'))
    p.add_argument('name', nargs='?', help='resource or shared path (repo:name or name)')
    p.add_argument('--wp', help='holder work package')
    p.add_argument('--repo', help='repository id when --wp does not identify it')
    p.add_argument('--note')
    p.add_argument('--out-of-order', action='store_true',
                   help='acquire: grant a free lock before its queue (needs --note); a held lock is never taken')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_lock)

    p = sub.add_parser('merge', parents=[common], help='merge queue: add, done, drop, list')
    p.add_argument('action', choices=('add', 'done', 'drop', 'list'))
    p.add_argument('wp', nargs='?')
    p.add_argument('--pr')
    p.add_argument('--evidence')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_merge)

    p = sub.add_parser('worktrees', parents=[common], help='worktrees of every repository (read-only)')
    p.add_argument('--json', action='store_true')
    p.add_argument('--prune', action='store_true', help='list worktrees of merged or closed packages that can go')
    p.add_argument('--apply', action='store_true', help='with --prune: remove them (git worktree remove)')
    p.set_defaults(func=cmd_worktrees)

    p = sub.add_parser('review-start', parents=[common],
                       help='automatic findings, report skeleton and clone command for a review round')
    p.add_argument('wp')
    p.add_argument('--ref', help='branch or SHA to review (default: the package branch)')
    p.add_argument('--pr', help='PR URL, recorded in the WP row')
    p.add_argument('--since', help='previous reviewed SHA: prints the revision diff command')
    p.add_argument('--round', type=int, help='resubmission number (report file suffix -rN)')
    p.add_argument('--coordinator-acceptance', action='store_true',
                   help='acceptance by the coordinator for a package class the owner allowed (coordinator_acceptance)')
    p.add_argument('--no-fetch', action='store_true',
                   help='do not fetch origin (by default review-start updates remote-tracking refs)')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_review_start)

    p = sub.add_parser('close', parents=[common], help='program completion: --check or --apply')
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--check', action='store_true', help='list blockers only')
    mode.add_argument('--apply', action='store_true', help='closeout report, state: closed, commit')
    p.add_argument('--summary', help='result against the completion condition (for the closeout report)')
    p.add_argument('--prs-verified', metavar='EVIDENCE',
                   help='PRs of branches still on origin were verified closed without gh (how)')
    p.add_argument('--no-commit', action='store_true', help='do not commit or archive')
    p.add_argument('--goal-confirmed', metavar='EVIDENCE',
                   help='close although PLAN.md has no written completion condition (how the goal was verified)')
    p.set_defaults(func=cmd_close)

    p = sub.add_parser('reopen', parents=[common], help='make a closed program active again')
    p.add_argument('reason')
    p.set_defaults(func=cmd_reopen)

    p = sub.add_parser('upgrade', parents=[common], help='add 0.2.0 tables to a 0.1.0 status.md')
    p.set_defaults(func=cmd_upgrade)
    runtime_commands.add_parsers(sub, common)
    return parser


def utf8_output():
    """stdout/stderr in UTF-8 whatever the locale: an agent session reads them through a pipe, where
    Windows would use the ANSI code page (cp1252) and fail on non-ASCII text."""
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding='utf-8', errors='replace')
        except (AttributeError, ValueError):  # replaced or detached streams have no reconfigure
            pass


def main(argv=None):
    utf8_output()
    args = build_parser().parse_args(argv)
    try:
        return runtime_commands.invoke(args)
    except (OrchError, delivery.DeliveryError, safe_edit.EditError, streams.StreamError, state_io.StateError,
            id_allocator.AllocationError, project_instructions.InstructionError,
            codex_transport.TransportError, OSError, subprocess.TimeoutExpired) as error:
        print(f'orch: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
