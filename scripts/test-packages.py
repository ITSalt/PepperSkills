#!/usr/bin/env python3
"""Validate built ZIP contents, extracted offline checks, and archive determinism.

Without arguments runs everything. Arguments choose groups of GROUPS, so that long suites can run
apart from each other; the contents of every archive are checked in each case. With --list first,
prints the suites it would run instead of running them."""
import hashlib
import json
from pathlib import Path
import random
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parent.parent
# Suites extracted from the skill and plugin ZIPs (the long selftest.py apart), those of the Codex
# copy inside the plugin ZIP, and the checks of the archives themselves.
GROUPS = ('skill', 'skill-selftest', 'plugin', 'plugin-selftest', 'codex', 'archives')
SUITES = ('selftest.py', 'runtime_selftest.py', 'reliability_selftest.py', 'autonomy_selftest.py',
          'regression_selftest.py', 'review_selftest.py', 'continuation_selftest.py',
          'research_selftest.py', 'owner_selftest.py', 'test_modernization.py',
          'test_report_quality.py', 'test_network_evidence.py', 'run_evals.py')
CODEX_SUITES = ('autonomy_selftest.py', 'owner_selftest.py')
SUBMISSION_SUITES = ('run_tests.py',)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_document_paths(document, package_root):
    """Check actual local Markdown links and resource paths outside command examples."""
    text = document.read_text(encoding='utf-8')
    text = re.sub(r'^```.*?^```[^\n]*$', '', text, flags=re.M | re.S)
    targets = re.findall(r'\]\(([^)]+)\)', text)
    targets += re.findall(r'`((?:(?:skills|scripts|assets|references|examples|evals)/)[^`\s]+)`', text)
    for target in targets:
        if re.match(r'^[a-zA-Z][a-zA-Z0-9+.-]*:', target) or target.startswith('#'):
            continue
        target = target.split('#', 1)[0]
        resolved = (document.parent / target).resolve()
        assert resolved.is_relative_to(package_root.resolve()), (document, target, 'outside package')
        assert resolved.exists(), (document, target, 'missing local resource')


def suites(root, name, is_plugin, results):
    """Every suite of an extracted archive: its group, script, working directory and arguments."""
    skill_root = root / 'skills' / name if is_plugin else root
    kind = 'plugin' if is_plugin else 'skill'
    for script in SUITES:
        group = f'{kind}-selftest' if script == 'selftest.py' else kind
        yield group, skill_root / 'scripts' / script, skill_root, ['--check-only'] * (script == 'run_evals.py')
    if is_plugin:
        for script in SUBMISSION_SUITES:
            yield 'archives', root / 'submission' / script, root, ['--out', str(results)]
        codex_scripts = root / 'codex/skills' / name / 'scripts'
        for script in CODEX_SUITES:
            yield 'codex', codex_scripts / script, codex_scripts, []


def main(args, dist=ROOT / 'dist'):
    listing = args[:1] == ['--list']
    groups = set(args[listing:] or GROUPS)
    if not groups <= set(GROUPS):
        raise SystemExit(f'usage: test-packages.py [--list] [GROUP...]; groups: {" ".join(GROUPS)}')
    plugins = sorted(p for p in (ROOT / 'plugins').glob('pepper-*') if (p / 'plugin.json').is_file())
    archives = []
    for plugin in plugins:
        version = json.loads((plugin / 'plugin.json').read_text(encoding='utf-8'))['version']
        directory = dist / plugin.name / version
        assert stat.S_IMODE(directory.stat().st_mode) == 0o755, directory
        product_archives = sorted(directory.glob('*.zip'))
        expected = ''.join(f'{sha(p)}  {p.name}\n' for p in product_archives)
        assert (directory / 'SHA256SUMS').read_text(encoding='ascii') == expected, directory
        archives.extend(product_archives)
    assert len(archives) == len(plugins) * 2, f'Expected two ZIPs per product; found {len(archives)}'
    for archive in archives:
        name = archive.name.split('.plugin.zip')[0] if archive.name.endswith('.plugin.zip') else archive.stem
        is_plugin = archive.name.endswith('.plugin.zip')
        with tempfile.TemporaryDirectory(prefix='pepperskills-unpack-') as raw:
            destination = Path(raw)
            with zipfile.ZipFile(archive) as zf:
                names = zf.namelist()
                assert names == sorted(names), f'unsorted entries: {archive}'
                assert len(names) == len(set(names)), f'duplicate entries: {archive}'
                assert all(n.startswith(name + '/') and '..' not in Path(n).parts for n in names)
                for info in zf.infolist():
                    mode = info.external_attr >> 16
                    assert not stat.S_ISLNK(mode), info.filename
                    assert info.date_time == (1980, 1, 1, 0, 0, 0)
                    assert info.compress_type == zipfile.ZIP_STORED
                    assert info.extra == b'' and info.comment == b''
                    assert stat.S_IMODE(mode) in (0o644, 0o755)
                    parts = Path(info.filename).parts
                    assert not any(v in parts for v in ('__pycache__', '.DS_Store', 'INSTALL.md'))
                    assert not info.filename.endswith(('.zip', '.skill', '.pyc'))
                    assert not ('registries-snapshot' in parts and info.filename.endswith('.json'))
                zf.extractall(destination)
            root = destination / name
            if is_plugin:
                manifest = json.loads((root / 'plugin.json').read_text(encoding='utf-8'))
                assert manifest['name'] == name
                assert (root / 'skills' / name / 'SKILL.md').is_file()
                skill_root = root / 'skills' / name
                for asset in ('logo', 'composerIcon'):
                    rel = manifest.get('extensions', {}).get('com.openai', {}).get('interface', {}).get(asset)
                    if rel:
                        assert (root / rel).is_file(), rel
            else:
                assert (root / 'SKILL.md').is_file()
                assert (root / 'LICENSE').is_file()
                skill_root = root
            for document in [root / 'LICENSE', root / 'NOTICE.md', skill_root / 'SKILL.md']:
                if document.is_file():
                    check_document_paths(document, root)
            for group, script, cwd, arguments in suites(root, name, is_plugin, destination / 'results'):
                if group not in groups or not script.is_file():
                    continue
                label = f'suite {archive.name}: {script.relative_to(root).as_posix()}'
                if listing:
                    print(label)
                    continue
                subprocess.run([sys.executable, str(script), *arguments], cwd=cwd, check=True,
                               stdout=subprocess.DEVNULL)
                print('PASS', label, flush=True)
            if not listing:
                print(f'PASS package {archive.relative_to(dist.parent)}')

    if listing or 'archives' not in groups:
        return
    # Recreate identical source files in different orders, modes, timestamps, umasks, and TZ.
    with tempfile.TemporaryDirectory(prefix='pepperskills-repro-') as raw:
        tmp = Path(raw)
        source_files = [p for p in (ROOT / 'plugins').rglob('*') if p.is_file()]
        for seed in (17, 4815):
            copied_root = tmp / f'repo-{seed}'
            copied_root.mkdir()
            order = list(source_files)
            random.Random(seed).shuffle(order)
            for index, original in enumerate(order):
                destination = copied_root / original.relative_to(ROOT)
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(original.read_bytes())
                destination.chmod(0o600 if (index + seed) % 2 else 0o777)
                destination.touch()
            (copied_root / 'LICENSE').write_bytes((ROOT / 'LICENSE').read_bytes())
            output = tmp / f'dist-{seed}'
            kind = 'skill' if seed == 17 else 'plugin'
            # Poison old siblings: a single-kind invocation must refresh both ZIPs.
            for source in archives:
                destination = output / source.relative_to(ROOT / 'dist')
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(b'STALE ARCHIVE')
            old_umask = __import__('os').umask(0o077 if seed == 17 else 0o027)
            env = __import__('os').environ.copy()
            env['TZ'] = 'Pacific/Honolulu' if seed == 17 else 'Europe/Moscow'
            try:
                subprocess.run([sys.executable, str(ROOT / 'scripts/package.py'), '--kind', kind,
                                '--repo-root', str(copied_root), '--output-root', str(output)],
                               check=True, env=env)
            finally:
                __import__('os').umask(old_umask)
            for source in archives:
                relative = source.relative_to(ROOT / 'dist')
                rebuilt = output / relative
                assert stat.S_IMODE(rebuilt.parent.stat().st_mode) == 0o755
                assert sha(source) == sha(rebuilt), f'archive changed with source environment: {source.name}'
    print('PASS reproducible ZIP metadata across file order, mtime, mode, umask, TZ, and source roots')


if __name__ == '__main__':
    main(sys.argv[1:])
