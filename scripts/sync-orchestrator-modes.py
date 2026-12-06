#!/usr/bin/env python3
"""Generate lightweight plugin skills from the orchestrator's public commands."""
import argparse
from pathlib import Path
import sys

PLUGIN = Path(__file__).resolve().parents[1] / 'plugins/pepper-orchestrator'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--write', action='store_true')
    mode.add_argument('--check', action='store_true')
    args = parser.parse_args()
    stale = []
    for command in sorted((PLUGIN / 'commands').glob('*.md')):
        name = command.stem
        header = command.read_text(encoding='utf-8').split('---\n', 2)[1]
        entry = (f'---\nname: {name}\n{header}disable-model-invocation: true\n---\n\n'
                 f'Read the [main Pepper Orchestrator skill](../pepper-orchestrator/SKILL.md) '
                 f'and follow its workflow for the current client. Select the `{name}` mode '
                 'and pass through the rest of the user request as its arguments. '
                 'Resolve workflow references and scripts relative to the main skill.\n')
        for root in ('skills', 'codex/skills'):
            folder = PLUGIN / root / name
            for rel, content in [('SKILL.md', entry), ('agents/openai.yaml',
                                   'policy:\n  allow_implicit_invocation: false\n')]:
                target = folder / rel
                if target.is_file() and target.read_text(encoding='utf-8') == content:
                    continue
                if args.write:
                    target.parent.mkdir(parents=True, exist_ok=True)
                    target.write_text(content, encoding='utf-8')
                else:
                    stale.append(str(target.relative_to(PLUGIN)))
    if stale:
        sys.exit('Regenerate orchestrator mode skills with --write: ' + ', '.join(stale))


if __name__ == '__main__':
    main()
