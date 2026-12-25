"""Review policy (0.23.0): rated findings, the decision "fix now or backlog" and the round limit, in code.

The reviewer rates a finding (impact, likelihood, origin; references/severity.md). `decide` maps the rating
to a decision by the `review_policy` block of orch.yaml. `orchestration/reviews.json` holds the rounds and
the findings of every package; no command reopens a package past the limit without an owner decision D-n.
"""
import argparse
import json
from pathlib import Path
import re
import time

import safe_edit
import state_io
import streams

IMPACT = ('critical', 'high', 'medium', 'low')               # strongest first
LIKELIHOOD = ('very_high', 'high', 'medium', 'low')          # most likely first
SHARES = {'very_high': '>= 50%', 'high': '10-50%', 'medium': '1-10%', 'low': '< 1%'}
ORIGINS = ('pr', 'base', 'unrelated')
ALWAYS = ('critical', 'high')
CHOICES = ('backlog', 'ask')
PRIOR = ('fixed', 'open', 'withdrawn')
POLICY_DEFAULTS = {
    'max_rounds': 3,                                          # reviews in all: 3 reviews = at most 2 reworks
    'fix': list(ALWAYS),                                      # impact levels that are always fixed
    'fix_if_likely': {'medium': 'very_high', 'low': 'very_high'},   # from this likelihood on; never = never
    'deferred': 'backlog',                                    # backlog | ask: the other findings
    'on_limit': 'backlog',                                    # backlog | ask: what is left after the last round
}
STORE = 'orchestration/reviews.json'
COPY = '.orch-backup/reviews.last.json'                     # the same text, written with every change
BACKLOG = 'review-backlog.md'
OPEN_ROWS = ('open', 'planned')
ROW_STATUSES = ('open', 'planned', 'done', 'rejected')
REQUIRED = ('id', 'title', 'file', 'scenario', 'severity', 'likelihood', 'basis', 'origin')
BLOCK = re.compile(r'(?ms)^[ \t]*```json[ \t]+findings[ \t]*\n(.*?)^[ \t]*```[ \t]*$')
FORMAT = 'format: references/severity.md, "Finding format"'


class ReviewError(streams.StreamError):
    pass


def _api():
    import runtime_commands
    return runtime_commands.api()


# ---------------------------------------------------------------- policy

def policy(config):
    raw = config.get('review_policy') if isinstance(config.get('review_policy'), dict) else {}
    result = {**POLICY_DEFAULTS, 'fix_if_likely': dict(POLICY_DEFAULTS['fix_if_likely']), 'decision': raw.get('decision')}
    for key in ('max_rounds', 'fix', 'deferred', 'on_limit'):
        if raw.get(key) is not None:
            result[key] = raw[key]
    if isinstance(raw.get('fix_if_likely'), dict):
        result['fix_if_likely'].update({k: v for k, v in raw['fix_if_likely'].items() if v is not None})
    return result


def setup_items(p):
    """(setting, value) of the policy as init shows them and D-1 records them."""
    return [('review rounds', str(p['max_rounds'])), ('always fixed', ', '.join(p['fix'])),
            ('medium impact, fixed from', p['fix_if_likely']['medium']), ('low impact, fixed from', p['fix_if_likely']['low']),
            ('other findings', p['deferred']), ('left after the last round', p['on_limit'])]


def problems(ws):
    """policy_errors, and a policy that names the setup decision but differs from what the owner confirmed there."""
    o = _api()
    found = policy_errors(ws.config, o.decision_ids(ws))
    p = policy(ws.config)
    if found or is_default(p):
        return found
    confirmed = o.setup_text(ws, str(p['decision']))
    differs = [name for name, value in setup_items(p) if confirmed is not None and f'{name}: {value}' not in confirmed.split('; ')]
    return [f'orch.yaml: review_policy differs from {p["decision"]} ({", ".join(differs)}): change it with orch.py '
            'review-policy set NAME=VALUE --decision D-n after a new answer of the owner'] if differs else []


def is_default(p):
    return all(p[key] == value or key == 'fix' and sorted(p[key]) == sorted(value)
               for key, value in POLICY_DEFAULTS.items())


def policy_errors(config, decision_ids=()):
    raw = config.get('review_policy')
    if raw is None:
        return []
    if not isinstance(raw, dict):
        return ['orch.yaml: review_policy must be a mapping (' + ', '.join(POLICY_DEFAULTS) + ', decision)']
    found = []
    unknown = set(raw) - set(POLICY_DEFAULTS) - {'decision'}
    if unknown:
        found.append('orch.yaml: review_policy has unknown keys: ' + ', '.join(sorted(unknown)))
    p = policy(config)
    if type(p['max_rounds']) is not int or p['max_rounds'] < 1:
        found.append('orch.yaml: review_policy.max_rounds must be a whole number >= 1')
    if not isinstance(p['fix'], list) or not set(ALWAYS) <= set(p['fix']) or set(p['fix']) - set(IMPACT):
        found.append('orch.yaml: review_policy.fix must hold critical and high, and may add medium, low')
    if raw.get('fix_if_likely') is not None and not isinstance(raw['fix_if_likely'], dict) or any(
            k not in IMPACT[2:] or v not in (*LIKELIHOOD, 'never') for k, v in p['fix_if_likely'].items()):
        found.append('orch.yaml: review_policy.fix_if_likely maps medium and low to ' + ' | '.join(LIKELIHOOD) + ' | never')
    for key in ('deferred', 'on_limit'):
        if p[key] not in CHOICES:
            found.append(f'orch.yaml: review_policy.{key} must be backlog or ask')
    if found:
        return found
    if p['decision'] is not None and not re.fullmatch(r'D-\d+', str(p['decision'])):
        found.append(f'orch.yaml: review_policy.decision {p["decision"]} must name an owner decision D-n, not an '
                     'assumption or a question')
    elif p['decision'] is not None and str(p['decision']) not in decision_ids:
        found.append(f'orch.yaml: review_policy.decision {p["decision"]} is not in decisions.md')
    elif p['decision'] is None and not is_default(p):
        found.append('orch.yaml: review_policy differs from the defaults: it needs decision: D-n (the owner\'s '
                     'recorded decision)')
    return found


def decide(finding, p):
    """'fix' | 'defer' | 'ask' for one rated finding. Pure: the same rating gives the same decision everywhere."""
    if finding['origin'] != 'pr':
        return 'defer'
    if finding['severity'] in p['fix']:
        return 'fix'
    threshold = p['fix_if_likely'].get(finding['severity'], 'never')
    # Class quality has no effect while the program runs, so nothing "happens": its likelihood is the lowest.
    likelihood = LIKELIHOOD[-1] if finding.get('class') == 'quality' else finding['likelihood']
    if threshold != 'never' and LIKELIHOOD.index(likelihood) <= LIKELIHOOD.index(threshold):
        return 'fix'
    return 'ask' if p['deferred'] == 'ask' else 'defer'


def describe(p):
    likely = ', '.join(f'{k} from {v} ({SHARES.get(v, "never")})' if v != 'never' else f'{k} never'
                       for k, v in p['fix_if_likely'].items() if k not in p['fix'])
    return (f'at most {p["max_rounds"]} review rounds; always fixed: {", ".join(p["fix"])}'
            + (f'; by likelihood: {likely}' if likely else '')
            + f'; other findings: {p["deferred"]}; left after the last round: {p["on_limit"]}')


def render_policy(p, decision=None):
    likely = ', '.join(f'{k}: {v}' for k, v in p['fix_if_likely'].items())
    lines = ['review_policy:', f'  max_rounds: {p["max_rounds"]}', f'  fix: [{", ".join(p["fix"])}]',
             f'  fix_if_likely: {{{likely}}}', f'  deferred: {p["deferred"]}', f'  on_limit: {p["on_limit"]}']
    if decision:
        lines.append(f'  decision: {decision}')
    return '\n'.join(lines) + '\n'


def changed_policy(p, pairs):
    """The policy with NAME=VALUE settings applied (init flags, review-policy set)."""
    p = {**p, 'fix': list(p['fix']), 'fix_if_likely': dict(p['fix_if_likely'])}
    for name, value in pairs:
        if name == 'max_rounds':
            if not re.fullmatch(r'\d+', str(value)) or int(value) < 1:
                raise ReviewError('max_rounds takes a whole number >= 1')
            p[name] = int(value)
        elif name in ('deferred', 'on_limit'):
            if value not in CHOICES:
                raise ReviewError(f'{name} takes backlog or ask')
            p[name] = value
        elif name in IMPACT[2:]:
            if value not in (*LIKELIHOOD, 'never'):
                raise ReviewError(f'{name} takes a likelihood: {", ".join(LIKELIHOOD)} or never')
            p['fix_if_likely'][name] = value
        else:
            raise ReviewError(f'{name}: no such review setting (max_rounds, medium, low, deferred, on_limit)')
    return p


# ---------------------------------------------------------------- findings of a reviewer

def parse_findings(text):
    """The findings block of a reviewer result, or a ReviewError that says what to ask the reviewer for."""
    blocks = BLOCK.findall(text)
    if len(blocks) != 1:
        raise ReviewError(f'the reviewer result needs exactly one ```json findings block, found {len(blocks)} '
                          f'([] when there is nothing to report); ask the reviewer for it, do not rate for them; {FORMAT}')
    try:
        items = json.loads(blocks[0])
    except ValueError as error:
        raise ReviewError(f'the findings block is not valid JSON: {error}; {FORMAT}') from error
    if not isinstance(items, list) or not all(isinstance(item, dict) for item in items):
        raise ReviewError(f'the findings block must be a list of objects; {FORMAT}')
    return items


def finding_problems(item, criteria=()):
    fid = item.get('id')
    name = fid if isinstance(fid, str) and re.fullmatch(r'F-\d+', fid) else None
    found = [] if name else ['a finding needs an id F-n']
    name = name or 'finding'
    for key in REQUIRED[1:]:
        if not isinstance(item.get(key), str) or not item[key].strip():
            found.append(f'{name}: {key} is missing')
    if item.get('severity') and item['severity'] not in IMPACT:
        found.append(f'{name}: severity must be one of {", ".join(IMPACT)}')
    if item.get('likelihood') and item['likelihood'] not in LIKELIHOOD:
        found.append(f'{name}: likelihood must be one of {", ".join(LIKELIHOOD)}')
    if item.get('origin') and item['origin'] not in ORIGINS:
        found.append(f'{name}: origin must be one of {", ".join(ORIGINS)}')
    if isinstance(item.get('basis'), str) and item['basis'].strip() and not re.match(
            r'(logs|reasoning):\s*\S.{9,}', item['basis'].strip(), re.S):
        found.append(f'{name}: basis must be "logs: <source, period, numbers>" or "reasoning: <conditions>"')
    criterion = item.get('criterion')
    if criterion:
        if criteria and criterion not in criteria:
            found.append(f'{name}: criterion {criterion} is not in the package ({", ".join(criteria)})')
        elif item.get('origin') == 'pr' and item.get('severity') in IMPACT[2:]:
            found.append(f'{name}: it breaks criterion {criterion}, so its severity is at least high '
                         '(or criterion is null when the criterion is met)')
    return found


STATES = {
    'not met': r'not met|unmet|fail(?:ed|s)?|violated|no|не выполнен[оаы]?|не пройден[оаы]?|нарушен[оаы]?|нет',
    'not checked': r'not checked|unchecked|not verified|unverified|n/a|не проверен[оаы]?|не проверял\w*',
    'met': r'met|pass(?:ed|es)?|ok|yes|fulfilled|satisfied|verified|выполнен[оаы]?|пройден[оаы]?|да',
}


def criterion_results(text, criteria=()):
    """{criterion: 'met' | 'not met' | 'not checked'} from the reviewer's table rows and list lines. A criterion is
    named by its id (`#1` when the package has no ids). A position may be a row of any table, so it only counts
    against the criterion.
    'not met' wins over another line about the same one; a 'not met' row without a name is kept as text."""
    found = {}
    for line in text.splitlines():
        if re.search(r'met / not met|met \| not met|выполнен / не выполнен', line):
            continue
        plain = re.sub(r'[*_`]', '', line).strip()
        cells = [c.strip() for c in plain.strip('|').split('|')] if plain.startswith('|') else []
        names = re.findall(r'(?<![\w-])(AC-\d+|#\d+)(?![\w-])', plain)
        bare = not names and cells and re.fullmatch(r'\d+\.?', cells[0])
        if bare:
            names = ['#' + cells[0].rstrip('.')]
        if not names:
            if any(re.fullmatch(r'not met|unmet|не выполнен[оаы]?', c, re.I) for c in cells) and not re.match(r'F-\d+', cells[0]):
                found[plain[:80]] = 'not met'
            continue
        state = None
        for name, words in STATES.items():
            word = rf'(?:{words})(?:\s*[.,:;(—–-].*)?'
            if any(re.fullmatch(word, c, re.I) for c in cells) or not cells and re.search(
                    rf'(?:[:—–=-]|AC-\d+|#\d+)\s*(?:{words})\b(?!\s+\w)', plain, re.I) or name == 'not met' and re.search(
                    r'\bnot met\b|\bне выполнен', plain, re.I):
                state = name
                break
        for name in names if state and not (bare and state != 'not met') else ():
            if name not in criteria and name[0] == '#' and 0 < int(name[1:]) <= len(criteria):
                if state != 'not met':
                    continue
                name = criteria[int(name[1:]) - 1]
            if found.get(name) != 'not met':
                found[name] = state
    return found


def unmet(text, criteria=()):
    return {name for name, state in criterion_results(text, criteria).items() if state == 'not met'}


def merge_findings(entry, items, number, criteria, result_text):
    """The findings of the package after this round: {id: finding}; refuses an incomplete result."""
    current = {k: json.loads(json.dumps(v)) for k, v in entry['findings'].items()}
    problems, seen = [], set()
    for item in items:
        fid = item.get('id')
        if fid in seen:
            problems.append(f'{fid} is listed twice')
            continue
        seen.add(fid)
        old, status = current.get(fid), item.get('status')
        if status is not None and status not in PRIOR:
            problems.append(f'{fid}: status must be one of {", ".join(PRIOR)}')
            continue
        if old is None and status in ('fixed', 'withdrawn'):
            problems.append(f'{fid}: no such finding in the previous rounds; a new finding has no status')
            continue
        merged = {**{k: old[k] for k in (*REQUIRED, 'class', 'criterion') if old and k in old},
                  **{k: v for k, v in item.items() if k != 'status' and v is not None}}
        if status in ('fixed', 'withdrawn'):
            old.update(status=status, closed_round=number)
            continue
        if old and status is None:
            problems.append(f'{fid} is a finding of round {old["round"]}: give its status ({", ".join(PRIOR)}), or '
                            'take a new id for a new finding')
            continue
        bad = finding_problems(merged, criteria)
        if bad:
            problems += bad
            continue
        rating = {k: merged[k] for k in ('severity', 'likelihood', 'origin')}
        record = {k: merged.get(k) for k in (*REQUIRED, 'class', 'criterion')}
        history = (old or {}).get('ratings', [])
        if not history or {k: history[-1][k] for k in rating} != rating:
            history = [*history, {**rating, 'round': number, 'by': 'reviewer'}]
        current[fid] = {**record, 'round': (old or {}).get('round', number), 'status': 'open', 'ratings': history,
                        **({'backlog': old['backlog']} if old and old.get('backlog') else {})}
    for fid, old in entry['findings'].items():
        if old['status'] == 'open' and old.get('decision') == 'fix' and fid not in seen:
            problems.append(f'{fid} was sent for a fix: the result must give its status ({", ".join(PRIOR)})')
    covered = {f.get('criterion') for f in current.values() if f['status'] in ('open', 'deferred')}
    results = criterion_results(BLOCK.sub('', result_text), criteria)
    for criterion in sorted(c for c, state in results.items() if state == 'not met' and c not in covered):
        if not criteria or criterion in criteria:
            problems.append(f'criterion {criterion} is "not met" without a finding that names it')
        else:
            problems.append(f'"{criterion}" is "not met", but it is no criterion of the package ({", ".join(criteria)})')
    silent = [c for c in criteria if c not in results and c not in covered]
    if silent:
        problems.append(f'no result for criterion {", ".join(silent)}: write one line for each one by its id, '
                        '"| AC-1 | <text> | met, not met or not checked | <evidence> |"')
    if problems:
        raise ReviewError('the reviewer result is incomplete: ' + '; '.join(problems) + f'; {FORMAT}')
    return current


def reclassify(findings, specs, reason, number):
    """The coordinator corrects a rating with a reason; the reviewer's rating stays in the record."""
    if specs and not (reason or '').strip():
        raise ReviewError('--reclassify needs --reason "<fact or argument the reviewer missed>"')
    for spec in specs or []:
        match = re.fullmatch(r'(F-\d+)=([a-z]+)/([a-z_]+)', spec)
        if not match or match.group(2) not in IMPACT or match.group(3) not in LIKELIHOOD:
            raise ReviewError(f'--reclassify takes F-n=<{"|".join(IMPACT)}>/<{"|".join(LIKELIHOOD)}>: {spec}')
        finding = findings.get(match.group(1))
        if not finding or finding['status'] != 'open':
            raise ReviewError(f'{match.group(1)}: no open finding with this id')
        finding.update(severity=match.group(2), likelihood=match.group(3))
        bad = finding_problems(finding)
        if bad:
            raise ReviewError('; '.join(bad))
        finding['ratings'].append({'severity': match.group(2), 'likelihood': match.group(3),
                                   'origin': finding['origin'], 'round': number, 'by': 'coordinator',
                                   'reason': reason.strip()})


# ---------------------------------------------------------------- rounds

def load(ws):
    path = ws.root / STORE
    if not path.is_file():
        path = ws.root / COPY  # A deleted ledger changes nothing: the next command writes it again.
    if not path.is_file():
        return {}
    try:
        data = json.loads(path.read_text(encoding='utf-8'))
    except ValueError as error:
        raise ReviewError(f'{STORE} is not valid JSON ({error}): restore it from Git') from error
    if not isinstance(data, dict):
        raise ReviewError(f'{STORE} must be a mapping: restore it from Git')
    return data


def save(ws, data):
    import runtime_commands
    path = ws.root / STORE
    path.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True) + '\n'
    runtime_commands.save(path, text)
    with state_io.transaction(ws.root):  # A rollback of the command takes the copy back too.
        (ws.root / COPY).parent.mkdir(exist_ok=True)
        state_io.record(ws.root / COPY, text.encode('utf-8'))
        state_io.atomic(ws.root / COPY, text.encode('utf-8'))


def new_entry():
    return {'rounds': [], 'cycle_start': 0, 'extra_rounds': 0, 'decisions': [], 'findings': {}, 'confirmed': [],
            'merged': False}


def review_reports(ws, wp):
    """(round, name, kind, path) of the review reports of a package, in order."""
    reports = []
    for path in (ws.root / 'reports').glob(f'{wp.lower()}-*.md'):
        match = re.fullmatch(re.escape(wp.lower()) + r'-(review|acceptance)-\d{8}(?:-r(\d+))?\.md', path.name)
        if match:
            reports.append((int(match.group(2) or 1), path.name, match.group(1), path))
    return sorted(reports)


def counted_reports(ws, wp):
    """Reports written with a round counter (0.23.0 and later): the ledger must know this package."""
    return [name for _, name, _, path in review_reports(ws, wp)
            if re.search(r'(?m)^(?:Round|Раунд) \d+ \((?:review|ревью) \d+ / \d+\)|^\*\*(?:Decision|Решение): .*; review \d+ of \d+',
                         path.read_text(encoding='utf-8'))]


def recovered(ws, wp):
    """The entry of a package reviewed before 0.23.0, from its reports. A package in flight keeps at least one
    round: old programs had no limit, so the limit must not stop them in the middle of a revision. A package
    reviewed with a ledger is not such a one: a lost ledger is restored, never guessed."""
    known = counted_reports(ws, wp)
    if known:
        raise ReviewError(f'{STORE} has no rounds of {wp}, but reports/{known[-1]} was written with them: restore the file '
                          f'from Git or a backup. Without any copy the owner decides about the package, and what is '
                          'left of it becomes a new package (orch.py new-wp)')
    entry = new_entry()
    for _, name, kind, path in review_reports(ws, wp):
        text = path.read_text(encoding='utf-8')
        verdict = re.search(r'(?m)^\*\*(?:Decision|Решение): `(ACCEPTED|REVISE) ', text)
        sha = re.search(r'`([0-9a-f]{7,40})`', text.split('\n', 1)[0])
        entry['rounds'].append({'number': len(entry['rounds']) + 1, 'kind': kind, 'sha': sha.group(1) if sha else '',
                                'report': f'reports/{name}', 'state': 'finished' if verdict else 'started',
                                'verdict': verdict.group(1) if verdict else None, 'counted': True, 'recovered': True})
    for item in entry['rounds'][:-1]:
        if item['state'] == 'started':
            item.update(state='abandoned')
    # What the old rounds cost is decided here, once: the last ones count, up to one below the limit.
    rounds = entry['rounds']
    cost = policy(ws.config)['max_rounds'] - (0 if current_round(entry) else 1)
    for item in rounds[:max(0, len(rounds) - cost)]:
        item['counted'] = False
    return entry


def entry_of(ws, wp, data=None):
    data = load(ws) if data is None else data
    return data.get(wp) or recovered(ws, wp)


def used(entry):
    """Counted rounds of the current cycle. A verified failure after a merge starts a new cycle."""
    return sum(1 for r in entry['rounds'][entry['cycle_start']:] if r.get('counted', True))


def limit(entry, p):
    return p['max_rounds'] + entry['extra_rounds']


def position(entry, p):
    """(rounds used, limit) of the current cycle."""
    return used(entry), limit(entry, p)


def current_round(entry):
    return entry['rounds'][-1] if entry['rounds'] and entry['rounds'][-1]['state'] == 'started' else None


def escalation_round(p):
    """The round whose REVISE moves the session to the stronger model: before the last rework, at most round 3."""
    return min(3, p['max_rounds'] - 1)


def failed_verifications(ws, wp):
    """Verification reports of wp with the verdict FAIL, automatic or live: the only reason for a new cycle."""
    found = []
    for path in sorted((ws.root / 'reports').glob(f'verify-{wp}-*.json')):
        try:
            data = json.loads(path.read_text(encoding='utf-8'))
        except (OSError, ValueError):
            continue
        if isinstance(data, dict) and data.get('wp') == wp and 'FAIL' in (data.get('automatic'), data.get('verdict')):
            found.append(path.name.split('.md.', 1)[0] + '.md')
    return list(dict.fromkeys(found))


def over(wp, count, top):
    return (f'{wp}: {count} of {top} review rounds are used (review_policy.max_rounds). What is left goes to the '
            f'review backlog ({BACKLOG}). Another round needs the owner: orch.py review-decide {wp} --extra-round '
            '--decision D-n')


def plan_round(ws, wp, sha, requested=None, post_accept=False):
    """The round review-start opens: {'number','used','limit','counted','new_cycle','resume'}; refuses one past
    the limit. An unfinished round is started again under its number and costs nothing."""
    bad = problems(ws)
    if bad:
        raise ReviewError('; '.join(bad))
    p = policy(ws.config)
    entry = entry_of(ws, wp)
    now = current_round(entry)
    if now and sha not in (now['sha'], '') and len(now.get('heads', [])) > 1 and sha not in now['heads']:
        # One new head inside an open round is free (a CI fix). More of them are revisions without review-finish.
        now['state'], now = 'abandoned', None
    count, top = position(entry, p)
    # A merge alone opens no new cycle: the status may be corrected by hand. A failed verification does, once.
    failures = [name for name in failed_verifications(ws, wp) if name not in entry.get('cycles', [])]
    cycle = bool(entry['merged'] and failures) and not now
    if now:
        counted = now.get('counted', True)
        if not counted and not post_accept and sha != now['sha'] and not now.get('recovered'):
            counted = True  # The free review of a base merge goes on at a head with other changes: a round.
            count += 1
            if count > top:
                raise ReviewError(over(wp, top, top))
        plan = {'number': now['number'], 'used': count, 'limit': top, 'counted': counted,
                'resume': now['report'], 'new_cycle': False}
    else:
        number = len(entry['rounds']) + 1
        if cycle:
            count, top = 0, p['max_rounds']
        counted = not post_accept or cycle
        if counted and count >= top:
            raise ReviewError(over(wp, count, top))
        plan = {'number': number, 'used': count + (1 if counted else 0), 'limit': top, 'counted': counted,
                'resume': None, 'new_cycle': cycle}
    if requested is not None and requested != plan['number']:
        raise ReviewError(f'{wp}: this is round {plan["number"]}, not {requested}; the plugin counts the rounds, omit --round')
    plan['failures'] = failures
    plan['entry'] = entry  # Read before the new report exists: it must not be recovered as an old round.
    return plan


def record_start(ws, wp, plan, sha, report, kind):
    data = load(ws)
    entry = data.get(wp) or plan['entry']
    if plan['new_cycle']:
        entry.update(cycle_start=len(entry['rounds']), extra_rounds=0, cycles=[*entry.get('cycles', []), *plan['failures']])
    entry['merged'] = False
    heads = []
    if plan['resume']:
        heads = [h for h in entry['rounds'].pop().get('heads', []) if h != sha]
    elif current_round(entry):
        entry['rounds'][-1]['state'] = 'abandoned'
    entry['rounds'].append({'number': plan['number'], 'kind': kind, 'sha': sha, 'report': report, 'state': 'started',
                            'verdict': None, 'counted': plan['counted'], 'started_at': int(time.time()),
                            'heads': [*heads, sha]})
    data[wp] = entry
    save(ws, data)


def status_changed(ws, wp, old, value, internal=False, research=False):
    """Hook of `set <WP> status`: no way around review-finish and the limit."""
    if research:
        return
    if not internal and old == 'REVIEW' and value == 'REVISE':
        raise ReviewError(f'{wp}: REVISE follows a review: orch.py review-finish {wp} --sha <full> --from <result> '
                          'decides it from the rated findings')
    data = load(ws)
    entry = data.get(wp)
    if not entry:
        return
    now = current_round(entry)
    if not internal and value == 'ACCEPTED' and entry['rounds'] and not entry['merged']:
        last = entry['rounds'][-1]
        if last['state'] != 'finished' or last['verdict'] != 'ACCEPTED':
            raise ReviewError(f'{wp}: round {last["number"]} is not finished as ACCEPTED: use review-finish and accept')
    if now and value in ('READY', 'DISPATCHING', 'IN_PROGRESS', 'REVISE'):
        now.update(state='abandoned')  # Work went on without review-finish: the round is used.
    elif value in ('MERGED', 'DEPLOYED_TEST', 'PROD', 'DONE') and not entry['merged']:
        entry['merged'] = True
    else:
        return
    save(ws, data)


def accept_problem(ws, wp, sha, report_text):
    """None when accept may record sha: a finished ACCEPTED round or a confirmed merge-only delta of it."""
    data = load(ws)
    entry = data.get(wp) or recovered(ws, wp)
    if not entry['rounds']:
        return f'{wp}: no review round is recorded: orch.py review-start {wp}, then review-finish'
    last = entry['rounds'][-1]
    match = bool(last['sha']) and sha.startswith(last['sha'])
    if last['state'] == 'finished' and last['verdict'] == 'ACCEPTED' and any(
            c['sha'] == sha and c.get('round') == last['number'] for c in entry['confirmed']):
        return None  # A later round on the same head replaces the confirmation.
    if last['kind'] == 'acceptance' and match and last['state'] in ('started', 'finished'):
        if last['state'] == 'started':
            last.update(state='finished', verdict='ACCEPTED', finished_at=int(time.time()))
            data[wp] = entry
            save(ws, data)
        return None
    if last['state'] == 'started':
        return f'{wp}: round {last["number"]} is not finished: orch.py review-finish {wp} --sha <full> --from <result>'
    if last['state'] != 'finished' or last['verdict'] != 'ACCEPTED':
        return f'{wp}: round {last["number"]} ended {last["verdict"] or last["state"]}, not ACCEPTED'
    if not match:
        return (f'{wp}: round {last["number"]} accepted {last["sha"][:10]}, not {sha[:10]}: review the new head, or '
                f'orch.py review-confirm {wp} --sha {sha} when only the base was merged')
    return None


# ---------------------------------------------------------------- closing a round

def settle(findings, p, number, count, top):
    """Decide every open finding of a round. Returns (verdict, {'fix','defer','ask','limit'}) with verdict
    REVISE, ACCEPTED or ASK; changes findings in place."""
    groups = {'fix': [], 'defer': [], 'ask': [], 'limit': []}
    for fid, finding in sorted(findings.items(), key=lambda kv: int(kv[0][2:])):
        if finding['status'] != 'open':
            continue
        finding['decision'] = decide(finding, p)
        groups[finding['decision']].append(fid)
    if groups['fix'] and count < top:
        return 'REVISE', groups
    groups['limit'], groups['fix'] = groups['fix'], []
    if groups['limit'] and p['on_limit'] == 'ask' or groups['ask']:
        if p['on_limit'] != 'ask':  # Only the findings the owner wants to be asked about wait.
            groups['defer'] += groups['limit']
        return 'ASK', groups
    groups['defer'] += groups['limit']
    return 'ACCEPTED', groups


def backlog_rows(ws):
    path = ws.root / BACKLOG
    return ws.table(path, 'findings')[2] if path.is_file() else []


def row_of(rows, wp, finding):
    """The backlog row of a ledger finding: the id and the source must both fit."""
    o = _api()
    return next((r for r in rows if o.plain_id(r['id']) == finding.get('backlog') and
                 r['source'] == f'{wp} {finding["id"]}'), None)


def ledger_finding(data, row):
    """The ledger finding of a backlog row, or None."""
    wp, _, fid = row['source'].partition(' ')
    return data.get(wp, {}).get('findings', {}).get(fid)


def add_rows(ws, wp, entry, fids, reason):
    """Write findings to review-backlog.md once and mark them deferred; their RB ids."""
    o = _api()
    path = ws.root / BACKLOG
    if not path.is_file():
        template = (o.TEMPLATES / ws.lang / BACKLOG).read_text(encoding='utf-8')
        safe_edit.create(path, o.fill(template, {'PROGRAM_TITLE': ws.config.get('title') or ws.config.get('program')}))
    # Ids of the ledger count too: a lost table must not give one of them to another finding.
    ids = [o.plain_id(r['id']) for r in backlog_rows(ws)]
    ids += [f['backlog'] for e in (*load(ws).values(), entry) for f in e['findings'].values() if f.get('backlog')]
    lines, out = [], []
    for fid in fids:
        f = entry['findings'][fid]
        f.update(status='deferred', deferred_by=reason)
        row = row_of(backlog_rows(ws), wp, f)
        if row:  # Reported again: the row takes the rating of this round.
            out.append(f['backlog'])
            set_row(ws, f['backlog'], severity=f['severity'], likelihood=f['likelihood'], origin=f['origin'],
                    finding=f'{f["title"]} (`{f["file"]}`): {f["scenario"]}',
                    **({} if row['status'] in OPEN_ROWS else {'status': 'open', 'note': f'{_note(row)}open again: {reason}'}))
            continue
        new = o.next_id(ids, 'RB', ws)
        ids.append(new)
        f['backlog'] = new
        out.append(new)
        lines.append(o.row([new, f'{wp} {fid}', f'{f["title"]} (`{f["file"]}`): {f["scenario"]}', f['severity'],
                            f['likelihood'], f['origin'], 'open', '—', reason]))
    if lines:
        ws.rewrite_table(path, 'findings', lambda body: body + lines)
    return out


def set_row(ws, rid, **values):
    o = _api()
    columns = o.TABLES['findings'][1]

    def transform(body):
        result = []
        for line in body:
            cells = o.split_row(line)
            if cells and o.plain_id(cells[0]) == rid:
                for key, value in values.items():
                    cells[columns.index(key)] = o.cell(value)
                line = '| ' + ' | '.join(cells) + ' |'
            result.append(line)
        return result
    ws.rewrite_table(ws.root / BACKLOG, 'findings', transform)


def finding_line(f):
    return (f'**{f["id"]}** `{f["file"]}` — {f["title"]}: {f["scenario"]} (impact {f["severity"]}, likelihood '
            f'{f["likelihood"]}; {f["basis"]}' + (f'; breaks {f["criterion"]}' if f.get('criterion') else '') + ')')


def sections(entry, verdict, groups, number, lang):
    """Report sections review-finish writes from the findings: (previous, revise items, not required)."""
    findings, ru = entry['findings'], lang == 'ru'
    none = 'нет' if ru else 'none'
    earlier = [f for f in findings.values() if f['round'] < number and
               (f.get('closed_round') == number or f['status'] in ('open', 'deferred'))]
    words = {'fixed': 'исправлена', 'withdrawn': 'снята', 'open': 'открыта', 'deferred': 'в бэклоге'} if ru else \
        {'fixed': 'fixed', 'withdrawn': 'withdrawn', 'open': 'still open', 'deferred': 'in the backlog'}
    previous = '\n'.join(f'- {f["id"]} {f["title"]} -> {words[f["status"]]}'
                         + (f' ({f["backlog"]})' if f.get('backlog') else '') for f in earlier) or none
    fix = '\n'.join(f'{n}. {finding_line(findings[fid])}' for n, fid in enumerate(groups['fix'], 1)) or none
    rest = [fid for fid in findings if findings[fid]['status'] == 'deferred' or fid in groups['ask'] or
            verdict == 'ASK' and fid in groups['limit']]
    label = 'ждёт ответа владельца' if ru else 'waits for the owner'
    skip = '\n'.join(f'- {findings[fid].get("backlog") or label}: {finding_line(findings[fid])}, origin '
                     f'{findings[fid]["origin"]}' for fid in rest) or none
    return previous, fix, skip


def revise_text(ws, wp, entry, fids, number, count, top, sha):
    """The page an executor gets: only the findings to fix, and what not to touch."""
    findings = entry['findings']
    skip = [f for f in findings.values() if f['status'] == 'deferred']
    lines = [f'# Revision {wp}: findings of review round {number}', '',
             f'Reviewed head: `{sha}`. Review rounds used: {count} of {top}.', '',
             '## Fix these findings', '']
    lines += [f'{n}. {finding_line(findings[fid])}' for n, fid in enumerate(fids, 1)]
    lines += ['', 'Find the cause of each one and look for the same cause elsewhere in this package. Add a test that '
              'fails without the fix. Name every finding ID in your answer.', '', '## Not required', '',
              'Do not fix these now, even when it looks easy: they are in the review backlog.', '']
    lines += [f'- {f.get("backlog") or "—"} ({f["id"]}) {f["title"]}' for f in skip] or ['- none']
    return '\n'.join(lines) + '\n'


def write_revision(ws, wp, entry, fids, number, count, top, sha):
    import runtime_commands
    rel = f'reports/{wp.lower()}-revise-r{number}.md'
    runtime_commands.save(ws.root / rel, revise_text(ws, wp, entry, fids, number, count, top, sha))
    return rel


def revision_file(ws, wp):
    """The findings page of the last round when it asks for a revision."""
    entry = load(ws).get(wp)
    last = entry['rounds'][-1] if entry and entry['rounds'] else None
    rel = f'reports/{wp.lower()}-revise-r{last["number"]}.md' if last and last['verdict'] == 'REVISE' else None
    return rel if rel and (ws.root / rel).is_file() else None


def ask_owner(ws, wp, entry, fids, number, limit_reached, rel):
    """Open the owner question and block the package on it; the P-n."""
    o = _api()
    names = '; '.join(f'{fid} {entry["findings"][fid]["title"]} ({entry["findings"][fid]["severity"]}/'
                      f'{entry["findings"][fid]["likelihood"]})' for fid in fids)
    why = 'the last review round is used and findings are left' if limit_reached else 'findings need your choice'
    o.cmd_owner(argparse.Namespace(
        workspace=str(ws.root), action='add', target='P', where=rel, quiet=True,
        text=f'{wp}: review round {number}: {why}: {names}. Fix some of them in one more round, or move all to the '
             f'review backlog and go on? Record the answer: orch.py decide D "...", then orch.py review-decide {wp} '
             f'--fix {",".join(fids)} | --defer --decision D-n'))
    item = o.plain_id(o.open_owner_items(ws)[-1]['id'])
    o.cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status',
                                 text=f'BLOCKED (review {"limit" if limit_reached else "question"}: {item})', quiet=True,
                                 evidence=rel, internal=True))
    return item


def report_foreign(ws, wp, entry, fids, rel):
    """critical and high findings that this package did not cause are shown to the owner once."""
    o = _api()
    out = []
    for fid in fids:
        f = entry['findings'][fid]
        if f['origin'] != 'pr' and f['severity'] in ALWAYS:
            out.append(o.owner_item(ws, f'{f["backlog"]}: {f["severity"]} defect outside {wp} ({f["origin"]}): '
                                        f'{f["title"]} (`{f["file"]}`); decide when to fix it: orch.py findings wave '
                                        f'{f["backlog"]} --module <id>', rel, dedup=f'{f["backlog"]}: ', closed_too=True))
    return out


# ---------------------------------------------------------------- commands

def _decision(ws, value, entry=None, purpose='this'):
    o = _api()
    if not value or not re.fullmatch(r'D-\d+', value) or value not in o.decision_ids(ws):
        raise ReviewError(f'{purpose} needs --decision D-n: the owner\'s answer recorded with orch.py decide D "..."')
    if o.setup_text(ws, value):
        raise ReviewError(f'{value} records the settings confirmed at init, not an answer about {purpose}: ask the owner '
                          'and record it with orch.py decide D "..."')
    if entry is not None and value in entry['decisions']:
        raise ReviewError(f'{value} already granted a round of this package: one decision, one round')
    return value


def cmd_review_decide(args):
    """The owner's answer about findings left for them, or one more round for a package at the limit."""
    import runtime_commands
    ws = runtime_commands.workspace(args)
    ws.require_open('review-decide')
    o = _api()
    row, _, _ = o.wp_context(ws, args.wp)
    wp = args.wp
    with state_io.transaction(ws.root):
        data = load(ws)
        entry = data.get(wp)
        p = policy(ws.config)
        recovered(ws, wp) if not entry else None  # Names the way to restore a lost ledger.
        if not entry or not entry['rounds']:
            raise ReviewError(f'{wp}: no review round is recorded')
        _decision(ws, args.decision, entry, 'review-decide')
        if args.extra_round:
            if current_round(entry) or row['status'].startswith('BLOCKED (review'):
                raise ReviewError(f'{wp}: finish the open round or answer its question first (--fix | --defer)')
            count, top = position(entry, p)
            if count < top:
                raise ReviewError(f'{wp}: {count} of {top} rounds are used: no extra round is needed')
            entry['extra_rounds'] += 1
            entry['decisions'].append(args.decision)
            data[wp] = entry
            save(ws, data)
            ws.journal(f'{wp}: one more review round by {args.decision}', wp=wp, evidence=args.decision)
            print(f'{wp}: one more review round ({count} of {top + 1} used)')
            return 0
        question = re.fullmatch(r'BLOCKED \(review (?:limit|question): (P-\d+)\)', row['status'])
        if not question:
            raise ReviewError(f'{wp} is {row["status"]}: no review question is open')
        last = entry['rounds'][-1]
        pending = [fid for fid, f in entry['findings'].items() if f['status'] == 'open']
        chosen = [x.strip() for x in (args.fix or '').split(',') if x.strip()]
        if set(chosen) - set(pending):
            raise ReviewError(f'not open in {wp}: {", ".join(sorted(set(chosen) - set(pending)))} (open: '
                              f'{", ".join(pending)})')
        rest = [fid for fid in pending if fid not in chosen]
        rows = add_rows(ws, wp, entry, rest, f'owner {args.decision}')
        entry['decisions'].append(args.decision)
        for fid in chosen:
            entry['findings'][fid].update(decision='fix', decided_by=args.decision)
        count, top = position(entry, p)
        if chosen and count >= top:
            entry['extra_rounds'] += 1
            top += 1
        last['verdict'] = 'REVISE' if chosen else 'ACCEPTED'
        data[wp] = entry
        save(ws, data)
        rel = write_revision(ws, wp, entry, chosen, last['number'], count, top, last['sha']) if chosen else None
        status = 'REVISE' if chosen else 'REVIEW'
        o.cmd_set(argparse.Namespace(workspace=str(ws.root), wp=wp, column='status', text=status, quiet=True,
                                     evidence=f'{args.decision}; {last["report"]}', internal=True))
        report = ws.root / last['report']
        if report.is_file():
            text = report.read_text(encoding='utf-8')
            word = 'REVISE' if chosen else 'ACCEPTED'
            changed = re.sub(r'(?m)^(\*\*(?:Decision|Решение): `)(?:ACCEPTED|REVISE|ASK)( ' + re.escape(wp) + r'`\*\*.*)$',
                             lambda m: f'{m.group(1)}{word}{m.group(2)} ({args.decision})', text, count=1)
            runtime_commands.save(report, changed)
        if any(o.plain_id(i['id']) == question.group(1) for i in o.open_owner_items(ws)):
            o.cmd_owner(argparse.Namespace(workspace=str(ws.root), action='close', target=question.group(1),
                                           text=f'answered by {args.decision}'))
        ws.journal(f'{wp}: {args.decision}: ' + (f'fix {", ".join(chosen)}' if chosen else 'no more fixes')
                   + (f'; to the review backlog {", ".join(rows)}' if rows else ''), wp=wp, evidence=args.decision)
    if chosen:
        print(f'{wp}: REVISE by {args.decision}: fix {", ".join(chosen)}; review rounds {count} of {top}\n'
              f'next: send {rel} to the session (autonomy launch --wp {wp} --revision-file {rel} ...)')
    else:
        print(f'{wp}: findings moved to {BACKLOG}: {", ".join(rows) or "none"}\n'
              f'next: orch.py accept {wp} {last["sha"]} --report {last["report"]}')
    return 0


def merge_only_problems(ws, module, old, new, conflicts=False):
    """Why old..new is more than a merge of the base: each commit is an automatic merge of the base, or touches
    only generated files and ledgers. The tree of a merge is compared with Git's own merge of its parents.
    conflicts: a merge may also change the files in which Git found a conflict."""
    repo = module.repo
    base = streams.base_ref(repo)

    def git(*argv):
        return streams.git(repo.local, *argv)
    if git('merge-base', '--is-ancestor', old, new).returncode:
        return [f'{old[:10]} is not an ancestor of {new[:10]} (rebase or force-push)']
    allowed = [p for entry in repo.generated for p in entry['paths']] + list(repo.ledger_paths) + ['.orch-ledger/**']
    listed = git('rev-list', '--parents', f'{old}..{new}', '--not', base)
    if listed.returncode:
        return [f'git rev-list: {listed.stderr.strip()}']
    problems = []
    for line in listed.stdout.splitlines():
        commit, *parents = line.split()
        resolved = []
        if len(parents) == 1:
            changed = git('-c', 'core.quotePath=false', 'diff', '--no-renames', '--name-only', parents[0], commit)
            what = 'changes'
        elif len(parents) == 2 and git('merge-base', '--is-ancestor', parents[1], base).returncode == 0:
            merged = git('-c', 'core.quotePath=false', 'merge-tree', '--write-tree', '--name-only', '--no-messages', *parents)
            if merged.returncode not in (0, 1):
                problems.append('this Git cannot repeat a merge (merge-tree --write-tree needs 2.38)')
                continue
            tree, *conflicted = merged.stdout.splitlines()
            resolved = conflicted if conflicts else []
            changed = git('-c', 'core.quotePath=false', 'diff', '--no-renames', '--name-only', tree, commit)
            what = 'is a base merge with manual changes in'
        else:
            problems.append(f'{commit[:10]} merges something else than {base}')
            continue
        if changed.returncode:
            problems.append(f'{commit[:10]}: {changed.stderr.strip()}')
            continue
        outside = [f for f in changed.stdout.splitlines() if f and f not in resolved and not streams.matches_any(f, allowed)]
        if outside:
            problems.append(f'{commit[:10]} {what} {", ".join(outside[:3])}')
    return problems


def merges_base(module, old, new):
    """True when new contains a merge of the base that old did not have (a conflict may have been resolved)."""
    base = streams.base_ref(module.repo)
    if streams.git(module.repo.local, 'merge-base', '--is-ancestor', old, new).returncode:
        return False
    found = streams.git(module.repo.local, 'rev-list', '--merges', '--parents', f'{old}..{new}', '--not', base)
    return any(len(line.split()) == 3 and streams.git(module.repo.local, 'merge-base', '--is-ancestor',
                                                      line.split()[2], base).returncode == 0
               for line in found.stdout.splitlines())


def after_acceptance(ws, wp, module, sha):
    """True when sha only follows an accepted head by a merge of the base with resolved conflicts: its review is
    not a revision round. Any other commit on top, or a change outside the conflicts, is one."""
    entry = entry_of(ws, wp)
    rounds = [r for r in entry['rounds'] if r is not current_round(entry)]
    last = rounds[-1] if rounds else None
    if not last or last['state'] != 'finished' or last['verdict'] != 'ACCEPTED' or entry['merged']:
        return False
    old = streams.resolve_ref(module.repo, last['sha'])
    return bool(old) and old != sha and merges_base(module, old, sha) and not merge_only_problems(ws, module, old, sha, True)


def cmd_review_confirm(args):
    """Accept a new head that differs from the accepted one only by a merge of the base or regeneration."""
    import runtime_commands
    ws = runtime_commands.workspace(args)
    ws.require_open('review-confirm')
    o = _api()
    row, module, _ = o.wp_context(ws, args.wp)
    if not re.fullmatch(r'[0-9a-f]{40}', args.sha or ''):
        raise ReviewError('review-confirm requires --sha <full 40-character SHA> of the new PR head')
    if not args.no_fetch:
        fetched = streams.git(module.repo.local, 'fetch', '-q', 'origin')
        if fetched.returncode:
            raise ReviewError(f'git fetch origin failed: {fetched.stderr.strip()}')
    sha = o.resolve_commit(module.repo, args.sha)
    old, report = o.accepted_revision(ws, args.wp)
    entry = entry_of(ws, args.wp)
    if not old or not report or not entry['rounds'] or entry['rounds'][-1].get('verdict') != 'ACCEPTED':
        raise ReviewError(f'{args.wp}: no accepted revision to compare with')
    old = o.resolve_commit(module.repo, old)
    if old == sha:
        raise ReviewError(f'{sha[:10]} is already accepted')
    problems = merge_only_problems(ws, module, old, sha)
    if problems:
        raise ReviewError(f'{args.wp}: {old[:10]}..{sha[:10]} is more than a merge of the base: ' + '; '.join(problems[:5])
                          + f'; run a review: orch.py review-start {args.wp} --since {old}')
    with state_io.transaction(ws.root):
        data = load(ws)
        entry = entry_of(ws, args.wp, data)
        entry['confirmed'].append({'sha': sha, 'from': old, 'round': entry['rounds'][-1]['number'], 'at': int(time.time())})
        data[args.wp] = entry
        save(ws, data)
        ws.journal(f'{args.wp}: {old[:10]}..{sha[:10]} is a merge of the base only', wp=args.wp, evidence=sha)
        return o.cmd_accept(argparse.Namespace(workspace=str(ws.root), wp=args.wp, sha=sha, report=report))


def cmd_findings(args):
    """The review backlog: list, set one row, or make a fix package from rows."""
    import runtime_commands
    ws = runtime_commands.workspace(args)
    o = _api()
    rows = backlog_rows(ws)
    if args.action == 'list':
        shown = [r for r in rows if (args.all or r['status'] in OPEN_ROWS) and
                 (not args.wp or r['source'].split(' ', 1)[0] == args.wp)]
        rank = {name: n for n, name in enumerate(IMPACT)}
        shown.sort(key=lambda r: (rank.get(r['severity'], 9), LIKELIHOOD.index(r['likelihood'])
                                  if r['likelihood'] in LIKELIHOOD else 9))
        if args.json:
            print(json.dumps(shown, ensure_ascii=False, indent=2))
        else:
            for r in shown:
                print(f'{r["id"]} | {r["severity"]}/{r["likelihood"]} | {r["origin"]} | {r["status"]} | {r["source"]} | {r["finding"]}')
            print(f'review backlog: {len(shown)} rows' + ('' if args.all else ' open'))
        return 0
    ws.require_open('findings')
    known = {o.plain_id(r['id']): r for r in rows}
    ids = [x.strip().upper() for x in (args.target or '').split(',') if x.strip()]
    if not ids or set(ids) - set(known):
        raise ReviewError(f'no such row in {BACKLOG}: {", ".join(sorted(set(ids) - set(known))) or "give RB-n"}')
    with state_io.transaction(ws.root):
        data = load(ws)
        if args.action == 'set':
            if bool(args.status) + bool(args.waive_prod) != 1 or args.status and args.status not in ROW_STATUSES:
                raise ReviewError(f'findings set RB-n takes --status {"|".join(ROW_STATUSES)} --evidence TEXT, or '
                                  '--waive-prod D-n')
            for rid in ids:
                row = known[rid]
                known_finding = ledger_finding(data, row)
                if args.decision:
                    _decision(ws, args.decision, purpose='findings set')
                if args.waive_prod:
                    _decision(ws, args.waive_prod, purpose='--waive-prod')
                    if known_finding:
                        known_finding['waived'] = args.waive_prod
                        save(ws, data)
                    set_row(ws, rid, note=f'{_note(row)}prod waived by {args.waive_prod}')
                    ws.journal(f'{rid}: may stay open on production by {args.waive_prod}', evidence=args.waive_prod)
                    continue
                if args.status in ('done', 'rejected') and not args.evidence:
                    raise ReviewError(f'--status {args.status} needs --evidence "<commit, test or reason>"')
                if args.wp and args.wp == row['source'].split(' ', 1)[0]:
                    raise ReviewError(f'{rid} is a finding of {args.wp}: name the package that fixes it')
                if args.wp and args.wp not in ws.wp_rows():
                    raise ReviewError(f'{args.wp}: no such package in status.md')
                if args.status == 'rejected' and row['severity'] in ALWAYS:
                    _decision(ws, args.decision, purpose=f'rejecting a {row["severity"]} finding')
                if args.status == 'done' and row['severity'] in ALWAYS and row['origin'] == 'pr' and not args.decision and \
                        not (args.wp or o.plain_id(row['wp']) in ws.wp_rows()):
                    raise ReviewError(f'{rid} is {row["severity"]}: name the package that fixed it (--wp WP-X), or the '
                                      'owner\'s decision (--decision D-n)')
                if known_finding:
                    known_finding.pop('closed_by', None)
                    if args.decision and args.status in ('done', 'rejected'):
                        known_finding['closed_by'] = args.decision
                    save(ws, data)
                set_row(ws, rid, status=args.status, **({'wp': args.wp} if args.wp else {}),
                        **({'note': f'{_note(row)}{args.evidence}' + (f' ({args.decision})' if args.decision else '')}
                           if args.evidence else {}))
                ws.journal(f'{rid}: {args.status}', evidence=args.evidence or 'orch.py findings set')
            print(f'{", ".join(ids)} updated')
            return 0
        if not args.module:
            raise ReviewError('findings wave RB-1,RB-2 --module <id> [--slug <slug>]')
        taken = [rid for rid in ids if known[rid]['status'] != 'open']
        if taken:
            raise ReviewError(f'not open: {", ".join(taken)}')
        before = set(ws.wp_rows())
        o.cmd_new_wp(argparse.Namespace(workspace=str(ws.root), module=args.module, slug=args.slug or 'review-backlog',
                                        title='Review backlog: ' + ', '.join(ids), request_id=None))
        fresh = o.Workspace(ws.root)
        wp = (set(fresh.wp_rows()) - before).pop()
        path = o.wp_file(fresh, wp)
        text = path.read_text(encoding='utf-8').rstrip('\n')
        text += '\n\n## Findings of the review backlog\n\n' + '\n'.join(
            f'- {rid} ({known[rid]["severity"]}/{known[rid]["likelihood"]}, {known[rid]["source"]}): {known[rid]["finding"]}'
            for rid in ids) + '\n'
        runtime_commands.save(path, text)
        for rid in ids:
            set_row(fresh, rid, status='planned', wp=wp)
        fresh.journal(f'{wp}: fixes {", ".join(ids)} of the review backlog', wp=wp, evidence=BACKLOG)
    print(f'{wp}: {path}\nnext: write the goal, paths and one acceptance criterion per finding, then set it READY')
    return 0


def _note(row):
    return '' if row['note'] in ('', '—') else row['note'] + '; '


def cmd_review_policy(args):
    """Show the review policy, or change it by an owner decision."""
    import runtime_commands
    ws = runtime_commands.workspace(args)
    p = policy(ws.config)
    if args.action == 'show':
        if args.json:
            print(json.dumps(p, ensure_ascii=False, indent=2))
        else:
            print(describe(p) + f'; decision: {p["decision"] or "defaults"}')
        return 0
    ws.require_open('review-policy set')
    _decision(ws, args.decision, purpose='changing the review policy')
    pairs = [item.split('=', 1) if '=' in item else (item, '') for item in args.setting]
    if not pairs:
        raise ReviewError('review-policy set NAME=VALUE ... --decision D-n (max_rounds, medium, low, deferred, on_limit)')
    p = changed_policy(p, pairs)
    path = ws.root / 'orch.yaml'
    text = path.read_text(encoding='utf-8')
    block = render_policy(p, args.decision)
    found = re.search(r'(?m)^review_policy:.*\n(?:[ \t]+.*\n?)*', text)
    changed = text[:found.start()] + block + text[found.end():] if found else text.rstrip('\n') + '\n\n' + block
    runtime_commands.save(path, changed)
    ws.journal(f'review policy by {args.decision}: {describe(p)}', evidence=args.decision)
    print(describe(p))
    return 0


# ---------------------------------------------------------------- lint and release

def ledger_errors(ws):
    """reviews.json against the reports, the journal and the limit."""
    try:
        data = load(ws)
    except ReviewError as error:
        return [str(error)]
    o = _api()
    p = policy(ws.config)
    if problems(ws):
        return []
    found = [f'{STORE} is missing: copy {COPY} back'] if data and not (ws.root / STORE).is_file() else []
    finished = {}
    for r in ws.table(ws.status, 'journal')[2]:
        match = re.search(r'review round (\d+) finished', r['event'])
        if match and r['wp'] != '—':
            wp = o.plain_id(r['wp'])
            finished[wp] = max(finished.get(wp, 0), int(match.group(1)))
    for wp in sorted(set(ws.wp_rows()) - set(data)):
        known = counted_reports(ws, wp)
        if known:
            found.append(f'{STORE}: {wp}: no rounds, but reports/{known[-1]} was written with them: restore the file from Git')
    rows = backlog_rows(ws)
    ids = [o.plain_id(r['id']) for r in rows]
    found += [f'{BACKLOG}: {rid} is used twice' for rid in sorted({x for x in ids if ids.count(x) > 1})]
    for wp, entry in sorted(data.items()):
        for fid, f in sorted(entry.get('findings', {}).items()) if isinstance(entry, dict) else ():
            row = row_of(rows, wp, f)
            if f.get('status') == 'deferred' and not row:
                found.append(f'{BACKLOG}: {f.get("backlog")} ({wp} {fid}) is missing: restore the file from Git')
            elif f.get('status') == 'deferred' and (row['severity'], row['likelihood']) != (f['severity'], f['likelihood']):
                found.append(f'{BACKLOG}: {f["backlog"]}: rated {row["severity"]}/{row["likelihood"]}, {STORE} has '
                             f'{f["severity"]}/{f["likelihood"]}')
        try:
            if [r['number'] for r in entry['rounds']] != list(range(1, len(entry['rounds']) + 1)):
                found.append(f'{STORE}: {wp}: the round numbers are not 1..{len(entry["rounds"])}')
            if finished.get(wp, 0) > len(entry['rounds']):
                found.append(f'{STORE}: {wp}: the journal has round {finished[wp]}, the file only {len(entry["rounds"])}')
            count, top = position(entry, p)
            if count > top and not current_round(entry) and len(entry['decisions']) < entry['extra_rounds']:
                found.append(f'{STORE}: {wp}: {count} rounds with a limit of {top}')
            if entry['extra_rounds'] > len(entry['decisions']):
                found.append(f'{STORE}: {wp}: {entry["extra_rounds"]} extra rounds but {len(entry["decisions"])} decisions')
            for r in entry['rounds']:
                if r['state'] == 'finished' and not (ws.root / r['report']).is_file():
                    found.append(f'{STORE}: {wp}: round {r["number"]}: {r["report"]} is missing')
        except (KeyError, TypeError, AttributeError) as error:
            found.append(f'{STORE}: {wp}: damaged entry ({type(error).__name__}: {error}); restore it from Git')
    return found


def release_findings(ws, wps):
    """(blockers, others): deferred findings caused by the packages of a release. critical and high ones block
    production until their fix is released, before or together with it, or the owner decides (D-n).
    The ledger decides; review-backlog.md is its readable copy, so an edited or lost row opens nothing."""
    o = _api()
    packages, decisions, rows = ws.wp_rows(), o.decision_ids(ws), backlog_rows(ws)
    data = load(ws)
    blockers, others = [], []
    for wp in wps:  # Fail closed: findings that the ledger does not know, and a lost ledger.
        if wp in packages and wp not in data and counted_reports(ws, wp):
            blockers.append(f'{wp}: {STORE} has no rounds of this reviewed package, restore it')
    blockers += [f'{r["id"]} {r["source"]} ({r["severity"]}): not in {STORE}, restore it' for r in rows
                 if r['source'].split(' ', 1)[0] in wps and r['origin'] == 'pr' and r['severity'] in ALWAYS and
                 not ledger_finding(data, r)]
    for wp, entry in data.items():
        for f in entry['findings'].values() if wp in wps else ():
            if f['status'] != 'deferred' or f['origin'] != 'pr':
                continue
            row = row_of(rows, wp, f)
            text = f'{f.get("backlog")} {wp} ({f["severity"]}/{f["likelihood"]}, {row["status"] if row else "no row"})'
            fix = o.plain_id(row['wp']) if row and row['status'] in ('planned', 'done') else None
            shipped = fix in packages and fix != wp and (fix in wps or packages[fix]['status'] in ('PROD', 'DONE'))
            decision = next((f[key] for key in ('waived', 'closed_by') if f.get(key) in decisions), None)
            if f['severity'] in ALWAYS and not shipped and not decision:
                blockers.append(text + ('' if row else f': missing from {BACKLOG}, restore it') +
                                (f': the fix {fix} is not released' if fix and fix != wp else ''))
            elif row and row['status'] in OPEN_ROWS:
                others.append(text + (f': prod waived by {decision}' if decision else f': fixed by {fix}' if shipped else ''))
    return blockers, others


def deferred_criteria(ws, wp):
    """{F-n: criterion id} of deferred findings: verify finalize takes `DEFERRED F-n` for these criteria."""
    entry = load(ws).get(wp) or {'findings': {}}
    return {fid: f['criterion'] for fid, f in entry['findings'].items() if f['status'] == 'deferred' and f.get('criterion')}


def reviewer_context(ws, wp):
    """What a reviewer gets besides the diff: the scale, the findings to check and the ones to leave alone."""
    entry = entry_of(ws, wp)
    p = policy(ws.config)
    count, top = position(entry, p)
    check = [f for f in entry['findings'].values() if f['status'] == 'open' and f.get('decision') == 'fix']
    skip = [f for f in entry['findings'].values() if f['status'] == 'deferred']
    lines = [f'Review round {count} of {top}. Findings that are not fixed after the last round go to the backlog.']
    if check:
        lines += ['Previous findings, give each one a status (fixed, open, withdrawn) under its id:']
        lines += ['- ' + finding_line(f) for f in check]
    if skip:
        lines += ['Already in the backlog, do not report them again:']
        lines += [f'- {f["id"]} {f["title"]} (`{f["file"]}`)' for f in skip]
    taken = [int(fid[2:]) for fid in entry['findings']]
    lines.append(f'New findings take ids from F-{max(taken, default=0) + 1}.')
    lines.append('Report sections: `## Previous findings` (from round 2), `## Acceptance criteria` with the table '
                 '`| Criterion | Text | Result | Evidence |` (result: met, not met or not checked), then the findings block.')
    return '\n'.join(lines)


def add_parsers(sub, common):
    p = sub.add_parser('review-decide', parents=[common],
                       help='the owner\'s answer about findings left after a review, or one more round')
    p.add_argument('wp')
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument('--fix', metavar='F-1,F-3', help='fix these in one more round; the rest goes to the backlog')
    mode.add_argument('--defer', action='store_true', help='move all to the review backlog and go on')
    mode.add_argument('--extra-round', action='store_true', help='one more round for a package at the limit')
    p.add_argument('--decision', required=True)
    p.set_defaults(func=cmd_review_decide)
    p = sub.add_parser('review-confirm', parents=[common],
                       help='accept a new head that only merges the base (or regenerates files); uses no round')
    p.add_argument('wp')
    p.add_argument('--sha', required=True)
    p.add_argument('--no-fetch', action='store_true')
    p.set_defaults(func=cmd_review_confirm)
    p = sub.add_parser('findings', parents=[common], help='review backlog: list, set, wave')
    p.add_argument('action', choices=('list', 'set', 'wave'))
    p.add_argument('target', nargs='?', help='RB-n, or RB-1,RB-2')
    p.add_argument('--all', action='store_true', help='list: closed rows too')
    p.add_argument('--wp')
    p.add_argument('--status', help=' | '.join(ROW_STATUSES))
    p.add_argument('--evidence')
    p.add_argument('--decision')
    p.add_argument('--waive-prod', metavar='D-n', help='the owner lets this finding stay open on production')
    p.add_argument('--module', help='wave: module of the fix package')
    p.add_argument('--slug')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_findings)
    p = sub.add_parser('review-policy', parents=[common], help='show the review policy, or change it by a decision')
    p.add_argument('action', choices=('show', 'set'))
    p.add_argument('setting', nargs='*', metavar='NAME=VALUE')
    p.add_argument('--decision')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_review_policy)
