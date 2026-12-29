#!/usr/bin/env python3
"""Choose the scope of the repository checks: `short` or `full`.

`short` is only for a pull request into main in which every changed path belongs to Pepper
Vault. Any other event, path or doubt gives `full`. Run it in the checkout of the merge commit
that GitHub tests: the comparison is between that commit and its first parent, so it covers
exactly what the pull request changes in main.
"""
import json
import os
from pathlib import Path
import subprocess

BASE = 'main'
DIRECTORIES = ('products/pepper-vault/', 'docs/pepper-vault/')
FILES = ('.github/workflows/pepper-vault.yml',)
# Absent, regular and executable files. Symbolic links and submodules reach outside their path.
MODES = {'000000', '100644', '100755'}


def git(*args):
    return subprocess.run(['git', *args], check=True, stdout=subprocess.PIPE).stdout.decode('utf-8', 'surrogateescape')


def changes():
    """(old mode, new mode, path) of every changed file; a rename is a deletion and an addition."""
    fields = git('diff-tree', '-r', '-z', '--raw', '--no-renames', 'HEAD^1', 'HEAD').split('\0')
    if fields.pop() or len(fields) % 2:
        raise ValueError('unexpected output of git diff-tree')
    return [(*header.lstrip(':').split()[:2], path) for header, path in zip(fields[::2], fields[1::2])]


def full_reason(event_name, event):
    """Why the full run is needed, or None when the short one is enough."""
    if event_name != 'pull_request':
        return f'the event is {event_name}, not pull_request'
    pull = event['pull_request']
    if pull['base']['ref'] != BASE:
        return f'the pull request does not target {BASE}'
    parents = git('rev-list', '--parents', '-n', '1', 'HEAD').split()[1:]
    if len(parents) != 2 or parents[1] != pull['head']['sha']:
        return 'the checkout is not the merge commit of this pull request'
    changed = changes()
    if not changed:
        return 'the list of changed paths is empty'
    for old, new, path in changed:
        if not path.startswith(DIRECTORIES) and path not in FILES:
            return f'{path!a} is outside Pepper Vault'
        if {old, new} - MODES:
            return f'{path!a} is not a regular file'
    return None


def main():
    try:
        event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text(encoding='utf-8'))
        reason = full_reason(os.environ['GITHUB_EVENT_NAME'], event)
    except Exception as error:  # Whatever went wrong, the full run is the safe answer.
        reason = f'the scope is unknown: {type(error).__name__}: {error}'
    mode = 'full' if reason else 'short'
    print(f'Repository checks: {mode}: {reason or "only Pepper Vault files changed"}')
    with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as output:
        print(f'mode={mode}', file=output)


if __name__ == '__main__':
    main()
