#!/usr/bin/env python3
"""Deterministic Rust release packaging and strict asset validation."""
import argparse
import hashlib
import os
import platform
from pathlib import Path
import re
import subprocess
import tomllib
import zipfile

TARGETS = ('windows-x64', 'linux-x64', 'macos-arm64')

def version():
    value = tomllib.loads(Path('rust/Cargo.toml').read_text())['workspace']['package']['version']
    if not re.fullmatch(r'\d+\.\d+\.\d+', value):
        raise SystemExit('Workspace version must be major.minor.patch')
    ref = os.environ.get('GITHUB_REF', '')
    if ref.startswith('refs/tags/') and ref != f'refs/tags/v{value}':
        raise SystemExit(f'Tag does not match Cargo version {value}')
    for manifest in ('rust/core/Cargo.toml', 'rust/app/Cargo.toml', 'rust/updater/Cargo.toml'):
        actual = tomllib.loads(Path(manifest).read_text())['package']['version']
        if actual != value and actual != {'workspace': True}:
            raise SystemExit(f'{manifest}: version differs from workspace')
    return value

def package(target, root):
    v = version()
    os_name = {'Windows': 'windows', 'Linux': 'linux', 'Darwin': 'macos'}.get(platform.system())
    arch = {'AMD64': 'x64', 'x86_64': 'x64', 'arm64': 'arm64', 'aarch64': 'arm64'}.get(platform.machine())
    if f'{os_name}-{arch}' != target:
        raise SystemExit(f'Runner architecture does not match package target: {os_name}-{arch} != {target}')
    binary = 'signal-route-analyzer' + ('.exe' if target == 'windows-x64' else '')
    source = Path('rust/target/release') / binary
    if not source.is_file() or not source.stat().st_size:
        raise SystemExit(f'Missing binary: {source}')
    result = subprocess.run([str(source.resolve()), '--version'], text=True, capture_output=True, check=True)
    if result.stdout.strip() != f'signal-route-analyzer {v}':
        raise SystemExit('Packaged binary version differs from manifest')
    root.mkdir(parents=True, exist_ok=True)
    archive = root / f'signal-route-analyzer-{v}-{target}.zip'
    with zipfile.ZipFile(archive, 'w', zipfile.ZIP_DEFLATED) as z:
        z.write(source, binary)
        z.write('config.example.ini', 'config.example.ini')
        z.write('README.md', 'README.md')
        z.write('rust/MIGRATION.md', 'rust/MIGRATION.md')
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_suffix('.zip.sha256').write_text(f'{digest}  {archive.name}\n')
    print(archive)

def verify(root):
    v = version()
    names = {f'signal-route-analyzer-{v}-{target}.zip' for target in TARGETS}
    expected = names | {n+'.sha256' for n in names}
    actual = {p.name for p in root.iterdir()}
    if actual != expected:
        raise SystemExit(f'Asset mismatch: missing={expected-actual}, unexpected={actual-expected}')
    for name in sorted(names):
        archive = root/name
        if archive.stat().st_size == 0:
            raise SystemExit(f'Empty archive: {name}')
        if (root/(name+'.sha256')).read_text().split() != [hashlib.sha256(archive.read_bytes()).hexdigest(), name]:
            raise SystemExit(f'Checksum mismatch: {name}')
        with zipfile.ZipFile(archive) as z:
            binary = 'signal-route-analyzer.exe' if 'windows' in name else 'signal-route-analyzer'
            if set(z.namelist()) != {binary, 'README.md', 'config.example.ini', 'rust/MIGRATION.md'} or not z.getinfo(binary).file_size:
                raise SystemExit(f'Invalid archive contents: {name}')
    print(f'Validated {len(names)} platform archives and checksums')

if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('command', choices=['version', 'package', 'verify'])
    parser.add_argument('--target', choices=TARGETS)
    parser.add_argument('--dir', type=Path, default=Path('release'))
    args = parser.parse_args()
    if args.command == 'version': print(version())
    elif args.command == 'package':
        if not args.target: parser.error('--target required')
        package(args.target, args.dir)
    else: verify(args.dir)
