"""File-backed automatic verification and explicit live acceptance, shared by clients.

These records are evidence pointers, not a security boundary against a malicious
workspace writer. Only the coordinator may write them. All callers hold the short
workspace transaction when recording results.
"""
import hashlib
import json
from pathlib import Path
import re

import safe_edit

LIVE = '<!-- orch:live -->'


def digest(text):
    return hashlib.sha256(text.encode('utf-8')).hexdigest()


def criteria(text):
    section = re.search(r'(?ms)^## 3\.[^\n]*\n(.*?)(?=^## |\Z)', text)
    if not section:
        return []
    return [m.group(1).strip() for m in re.finditer(r'(?m)^\s*\d+\.\s+(.+)', section.group(1))]


def criteria_ids(text):
    """(id, text) of the acceptance criteria: `[AC-n]` when the plan named it (0.21.0), `#n` otherwise."""
    found = []
    for n, item in enumerate(criteria(text), 1):
        match = re.match(r'\[(AC-\d+)\]\s*(.*)', item)
        found.append((match.group(1), match.group(2).strip()) if match else (f'#{n}', item))
    return found


BLANK = re.compile(r'<[^<>]*>|[-—.…\s]+|(TODO|TBD|pending|placeholder)\s*([.…]*|:.*)', re.I | re.S)  # the word alone or with its note
STUB = re.compile(
    r'(TODO|TBD|pending|placeholder)(\s+[^\W\d_]+){1,2}[.…]*'   # up to two more words: "pending CI run"
    r'|(TODO|TBD)\s+(add|fill|write|define|describe|specify|decide|check|clarify|complete|provide|agree|run|test|verify|'
    r'implement|finish|update|by)\b.*', re.I | re.S)
UNFILLED = re.compile(r'\s*(pending|placeholder)\b|.*\b(TODO|TBD)\b|.*<[A-Za-z][^<>]*>', re.I | re.S)
UNFILLED_HINT = ('a cell with TODO, TBD, <field> or a leading "pending" or "placeholder" is not filled in; '
                 'quote program text in backticks')


def concrete(value):
    """False for an empty criterion or one that is only a placeholder. Markup, comparisons and status names inside
    a real sentence are content: '`<select>` element', 'status becomes `pending/0`', 'TODO items are sorted' (#64)."""
    value = re.sub(r'^\[AC-\d+\]\s*', '', value.strip())
    span = re.fullmatch(r'`+([^`]*)`+', value)  # Quoted as a whole: only a bare placeholder is one.
    if span:
        value = span.group(1).strip()
        return bool(value) and not BLANK.fullmatch(value)
    return bool(value) and not BLANK.fullmatch(value) and not STUB.fullmatch(value)


def filled(value):
    """A result cell (expected, actual, evidence) is stricter than a criterion: outside backticks a leading
    placeholder word ("pending QA"), TODO or TBD anywhere and a `<field>` mean that it is not filled in yet."""
    return concrete(value) and not UNFILLED.match(re.sub(r'`[^`]+`', '`', value))


def live_table(items):
    rows = [LIVE, '', '| # | Criterion | Expected | Actual | Evidence | Verdict |',
            '|---|-----------|----------|--------|----------|---------|']
    for n, item in enumerate(items, 1):
        rows.append(f'| {n} | {item.replace(chr(124), chr(92) + chr(124))} | TODO | TODO | TODO | WAIT |')
    return '\n'.join(rows) + '\n'


def record(root, report, wp, env, sha, verdict, items, rows):
    text = report.read_text(encoding='utf-8')
    safe_edit.create(Path(str(report) + '.checks.json'), json.dumps({
        'wp': wp, 'env': env, 'sha': sha, 'automatic': verdict,
        'report': report.relative_to(root).as_posix(), 'criteria': items,
        'automatic_digest': digest(text.split(LIVE)[0]), 'checks': rows,
    }, ensure_ascii=False, indent=2) + '\n')


def load(root, report, wp, env, sha):
    root, report = Path(root).resolve(), Path(report).resolve()
    report.relative_to(root / 'reports')  # never attest a foreign report
    latest = sorted((root / 'reports').glob(f'verify-{wp}-{env}-*.md.checks.json'),
                    key=lambda p: (p.stat().st_mtime_ns, str(p)))
    if not latest or latest[-1].resolve() != Path(str(report) + '.checks.json').resolve():
        raise ValueError('a newer automatic verification exists; finalize its report')
    data = json.loads(Path(str(report) + '.checks.json').read_text(encoding='utf-8'))
    if (data['wp'], data['env'], data['sha'], data['report']) != (wp, env, sha, report.relative_to(root).as_posix()):
        raise ValueError('verification report belongs to a different WP, environment or SHA')
    text = report.read_text(encoding='utf-8')
    if digest(text.split(LIVE)[0]) != data['automatic_digest']:
        raise ValueError('automatic verification section changed; run verify again')
    return data, text


def validate_live(data, text, verdict='PASS', deferred=None):
    """deferred: {F-n: criterion id} of review findings in the backlog; such a criterion may stand as
    `DEFERRED F-n` in a PASS report (0.23.0): what is left is recorded, not hidden."""
    items = data['criteria']
    if not items or not all(concrete(x) for x in items):
        raise ValueError('WP needs concrete numbered acceptance criteria in section 3 (a short phrase that starts with TODO, TBD, '
                         '"pending" or "placeholder" is not one; quote program text in backticks); run verify again')
    if LIVE not in text:
        raise ValueError('report has no live acceptance table')
    rows = []
    for line in text.split(LIVE, 1)[1].splitlines():
        cells = [x.strip().replace('\\|', '|') for x in re.split(r'(?<!\\)\|', line.strip())[1:-1]]
        if cells and cells[0].isdigit():
            rows.append(cells)
    if len(rows) != len(items):
        raise ValueError('record every acceptance criterion exactly once')
    for n, (item, cells) in enumerate(zip(items, rows), 1):
        if len(cells) != 6 or cells[0] != str(n) or cells[1] != item or not (
                cells[5] in ('PASS', 'FAIL', 'WAIT') or re.fullmatch(r'DEFERRED F-\d+', cells[5])):
            raise ValueError(f'live criterion {n} needs matching text and a verdict')
        if cells[5].startswith('DEFERRED '):
            name = re.match(r'\[(AC-\d+)\]', item)
            if (deferred or {}).get(cells[5][9:]) != (name.group(1) if name else f'#{n}'):
                raise ValueError(f'live criterion {n}: {cells[5][9:]} is not a deferred finding of this criterion')
            continue
        if verdict == 'PASS' and (cells[5] != 'PASS' or not all(filled(x) for x in cells[2:5])):
            raise ValueError(f'live criterion {n} needs matching text, expected/actual/evidence and PASS ({UNFILLED_HINT})')
    if verdict == 'FAIL' and not any(c[5] == 'FAIL' and all(filled(x) for x in c[2:5]) for c in rows):
        raise ValueError('FAIL needs an observed failed criterion with concrete evidence; use WAIT for unavailable tools '
                         f'({UNFILLED_HINT})')


def finalized(root, wp, env, sha):
    """Latest automatic record for this exact revision must have an intact PASS attestation."""
    candidates = []
    for path in (Path(root) / 'reports').glob('*.checks.json'):
        try:
            data = json.loads(path.read_text(encoding='utf-8'))
            if (data['wp'], data['env']) == (wp, env):
                candidates.append((path.stat().st_mtime_ns, path, data))
        except (OSError, ValueError, KeyError):
            if path.name.startswith(f'verify-{wp}-{env}-'):
                return False  # never fall back to an older PASS after corrupt evidence
            continue
    if not candidates:
        return False
    _, path, data = max(candidates, key=lambda x: (x[0], str(x[1])))
    try:
        report = Path(root) / data['report']
        data, text = load(root, report, wp, env, sha)
        final = json.loads(Path(str(report) + '.final.json').read_text(encoding='utf-8'))
        return data['automatic'] == 'PASS' and final == {
            'wp': wp, 'env': env, 'sha': sha, 'verdict': 'PASS', 'report_digest': digest(text)}
    except (OSError, ValueError, KeyError):
        return False
