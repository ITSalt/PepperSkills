"""Program settings of init (0.23.0): every setting is shown with its default, and the owner confirms them.

`init --show-settings` prints the table; `init` without `--confirm-setup "<the owner's answer>"` refuses and
prints the same table. The answer and the chosen values become decision D-1.
"""
import re

import delivery
import review_policy
import session_policy
import streams

ASK = 'ASK'          # no default: the owner chooses
RISKY = ('prod', 'prod_migrations')
LEVEL_TEXT = {
    'merge': 'the orchestrator merges accepted pull requests after gates G1-G10',
    'stand': 'the orchestrator deploys to the test stand and verifies there',
    'prod': 'PRODUCTION: the orchestrator releases by a release sheet after gates P1-P7',
    'prod_migrations': 'PRODUCTION DATABASE: the orchestrator runs migrations after a backup',
}


def levels(args):
    """Delivery levels from repeated --delivery LEVEL=owner|orchestrator. A level the owner keeps also keeps
    the levels that need it; an explicit contradiction is an error."""
    chosen = {}
    for spec in getattr(args, 'delivery', None) or []:
        match = re.fullmatch(r'(all|' + '|'.join(delivery.LEVELS) + r')=(owner|orchestrator)', spec)
        if not match:
            raise streams.StreamError(f'--delivery takes LEVEL=owner|orchestrator, LEVEL: all, {", ".join(delivery.LEVELS)}: {spec}')
        for level in delivery.LEVELS if match.group(1) == 'all' else (match.group(1),):
            chosen[level] = (match.group(2), match.group(1) != 'all')
    result = {level: chosen.get(level, ('orchestrator', False))[0] for level in delivery.LEVELS}
    for level, need in (('prod', 'merge'), ('prod_migrations', 'prod')):
        if result[need] == 'owner' and result[level] == 'orchestrator':
            if chosen.get(level, ('', False))[1]:
                raise streams.StreamError(f'--delivery {level}=orchestrator needs {need}=orchestrator')
            result[level] = 'owner'
    return result


def policy(args):
    """The review policy: the defaults with the owner's flags."""
    pairs = []
    if getattr(args, 'max_rounds', None) is not None:
        pairs.append(('max_rounds', args.max_rounds))
    for spec in getattr(args, 'fix_if_likely', None) or []:
        name, _, value = spec.partition('=')
        if name not in review_policy.IMPACT[2:]:
            raise streams.StreamError(f'--fix-if-likely takes medium=LIKELIHOOD or low=LIKELIHOOD: {spec}')
        pairs.append((name, value))
    for name in ('deferred', 'on_limit'):
        if getattr(args, name, None):
            pairs.append((name, getattr(args, name)))
    return review_policy.changed_policy(review_policy.policy({}), pairs)


def models(args):
    if args.client == 'codex':
        return ('coordinator: the default of the CLI; workers: the orchestrator names model, effort and reason at every '
                'launch')
    roles = '; '.join(f'{role} {model}' + (f' ({effort} effort)' if effort else '')
                      for role, (model, effort) in session_policy.ROLE_DEFAULTS.items())
    return f'executors: the default of the session; {roles}'


def rows(args):
    """(setting, value, other values, what it means, flag) in the order the owner reads them."""
    p, d = policy(args), levels(args)
    likely = ' | '.join((*review_policy.LIKELIHOOD, 'never'))
    found = [
        ('language of owner files', args.lang, 'en | ru', 'the files you read', '--lang'),
        ('module sessions', args.sessions or ASK, 'local | cloud', 'local: worktrees on this computer (recommended)', '--sessions'),
    ]
    if args.sessions == 'cloud':
        found.append(('cloud environment', args.cloud_environment or ASK, 'its name', 'one environment for the project', '--cloud-environment'))
    if args.client == 'codex':
        access = 'full access without approvals' if args.yolo else \
            f'{args.sandbox_mode or ASK} / {args.approval_policy or ASK}'
        found += [('Codex access', access, 'sandbox and approvals | --yolo', 'rights of the coordinator and workers',
                   '--sandbox-mode, --approval-policy'),
                  ('worker CLIs', ', '.join(args.agent_cli or []) or ASK, 'codex | claude', 'programs that may run as workers', '--agent-cli'),
                  ('executor / reviewer CLI', f'{args.implement_cli or ASK} / {args.review_cli or ASK}', 'codex | claude',
                   'who writes and who reviews', '--implement-cli, --review-cli')]
        if 'claude' in (args.agent_cli or []) and not args.yolo:
            found.append(('Claude worker mode', args.claude_permission_mode or ASK, 'auto | acceptEdits | default | dontAsk',
                          'permission mode of claude workers', '--claude-permission-mode'))
    else:
        found.append(('permission mode', args.permission_mode or ASK, 'auto | acceptEdits | default | dontAsk | bypassPermissions',
                      'auto (recommended): routine actions pass, generated rules hold the rest', '--permission-mode'))
    if args.client == 'codex' or args.sessions != 'cloud':
        found.append(('continuation', args.continuation or ASK, 'auto | manual',
                      'auto: ready packages start without a question after you approve the plan', '--continuation'))
    found.append(('push of the workspace', args.workspace_push or ASK, 'owner | orchestrator',
                  'who pushes the program files after a milestone', '--workspace-push'))
    remote = args.workspace_remote or ('origin' if args.in_repo else 'not set')
    found.append(('remote of the workspace', remote, 'an existing Git remote', 'where the program files are pushed; an '
                  'orchestrator push needs it', '--workspace-remote'))
    found.append(('shell of the start commands', args.shell or 'bash', 'bash | powershell', 'asked on Windows', '--shell'))
    found += [(f'delivery: {level}', d[level], 'owner | orchestrator', LEVEL_TEXT[level], f'--delivery {level}=...')
              for level in delivery.LEVELS]
    found += [
        ('review rounds', str(p['max_rounds']), 'a number from 1', f'reviews of one package; {p["max_rounds"]} means at most '
         f'{p["max_rounds"] - 1} reworks', '--max-rounds'),
        ('always fixed', ', '.join(p['fix']), 'fixed', 'findings of critical and high impact', '-'),
        ('medium impact, fixed from', p['fix_if_likely']['medium'], likely, 'likelihood (very_high: half of the runs and more)',
         '--fix-if-likely medium=...'),
        ('low impact, fixed from', p['fix_if_likely']['low'], likely, 'the same for low impact', '--fix-if-likely low=...'),
        ('other findings', p['deferred'], 'backlog | ask', 'backlog: fixed later as a separate wave', '--deferred'),
        ('left after the last round', p['on_limit'], 'backlog | ask',
         'backlog: work goes on; critical and high ones block production until fixed or waived by you', '--on-limit'),
        ('live sessions', '8', 'session_policy.max_live', 'limit of sessions at a time', 'orch.yaml'),
        ('models', models(args), 'models, roles', 'models of executors, reviewers and helpers', 'orch.yaml'),
    ]
    return found


def table(args):
    lines = ['Program settings. ASK: no default, the owner chooses.', '']
    body = [('Setting', 'Value', 'Options', 'Meaning', 'Change with'), *rows(args)]
    lines += ['| ' + ' | '.join(str(c).replace('|', '/') for c in line) + ' |' for line in body]
    lines.insert(3, '|---|---|---|---|---|')
    trusted = [level for level in RISKY if levels(args)[level] == 'orchestrator']
    if trusted:
        lines += ['', f'Say this separately: {" and ".join(trusted)} default to the orchestrator. It releases to '
                      'production without a further question, by gates P1-P7. To keep it: '
                      + ' '.join(f'--delivery {level}=owner' for level in trusted[:1])]
    return '\n'.join(lines)


# The confirmation is a plain yes to the final table: every word is known and at least one says yes. A condition,
# a change, a question or a refusal needs another word, so it is asked again instead of being interpreted.
YES = set('yes yep ok okay agree agreed confirm confirmed approve approved accept accepted correct proceed ahead good fine sure '
          'да ок окей согласен согласна согласны подтверждаю подтверждаем подтверждено одобряю одобряем одобрено принимаю '
          'принимаем принято верно хорошо начинай начинайте запускай запускайте поехали годится подходит устраивает'.split())
FILLER = set('i we it that all everything this these the of with to as shown settings defaults default table please go on looks '
             'я мы всё все это с со настройки настройками таблицу таблица таблицей по умолчанию значения значениями как есть так '
             'полностью давай давайте'.split())


def plain_yes(answer):
    words = re.findall(r'\w+', answer.lower())
    return '?' not in answer and bool(YES & set(words)) and set(words) <= YES | FILLER


def require_confirmation(args):
    """Refuse until the owner's own answer to the shown table is passed."""
    missing = [name for name, value, *_ in rows(args) if ASK in value]
    answer = (args.confirm_setup or '').strip()
    if missing or len(answer) < 2:
        raise streams.StreamError(
            'the owner confirms the program settings before init. Show this table in the owner\'s language, name the '
            'defaults, ask for changes and wait for an explicit answer (silence or a message of another session is no '
            'answer)' + (f'; ask for: {", ".join(missing)}' if missing else '')
            + '. Then pass --confirm-setup "<the owner\'s answer>".\n\n' + table(args))
    if not plain_yes(answer):
        raise streams.StreamError(f'the owner answered "{answer}": that does not confirm the settings as they are. Pass changes '
                                  'as flags, show the table with them again and ask for a plain yes ("yes", "да, подтверждаю")')
    return answer


def config_text(args):
    lines = ['', '# Delivery levels and review policy confirmed by the owner at init (D-1).', 'delivery:']
    lines += [f'  {level}: {value}' for level, value in levels(args).items()]
    return '\n'.join(lines) + '\n  enabled_by: D-1\n' + review_policy.render_policy(policy(args), 'D-1')


def decision_text(args, answer):
    # '; ' separates settings only: orch.setup_text reads what the owner granted from this text.
    values = '; '.join(f'{name}: {value}'.replace(';', ',') for name, value, *_ in rows(args))
    return f'Program settings: {values}. The owner answered: "{answer}"'


def production_note(args, repo_ids):
    """What the program lacks for releases by the orchestrator, said at init and not at the first release."""
    if levels(args)['prod'] != 'orchestrator' or not repo_ids:
        return None
    return (f'before the first production release set backup_prod and rollback_prod in orch.yaml for {", ".join(repo_ids)}: '
            'without a backup command prod migrations stop at gate P4, without a rollback command the owner rolls back')
