#!/usr/bin/env python3
"""Deterministic Rust release packaging and strict asset validation."""
import argparse
import hashlib
import os
import platform
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import zipfile

TARGETS = ('windows-x64', 'linux-x64', 'macos-arm64')

def version():
    value = tomllib.loads(Path('rust/Cargo.toml').read_text(encoding='utf-8'))['workspace']['package']['version']
    if not re.fullmatch(r'\d+\.\d+\.\d+', value):
        raise SystemExit('Workspace version must be major.minor.patch')
    ref = os.environ.get('GITHUB_REF', '')
    if ref.startswith('refs/tags/') and ref != f'refs/tags/v{value}':
        raise SystemExit(f'Tag does not match Cargo version {value}')
    if os.environ.get('RELEASE_PUBLISH_REQUESTED', '').lower() == 'true' and not ref.startswith('refs/tags/v'):
        raise SystemExit('Manual publication requires selecting a version tag, not a branch')
    packages = {}
    for manifest in ('rust/core/Cargo.toml', 'rust/app/Cargo.toml', 'rust/updater/Cargo.toml'):
        package = tomllib.loads(Path(manifest).read_text(encoding='utf-8'))['package']
        actual = package['version']
        packages[package['name']] = value
        if actual != value and actual != {'workspace': True}:
            raise SystemExit(f'{manifest}: version differs from workspace')
    locked = tomllib.loads(Path('rust/Cargo.lock').read_text(encoding='utf-8'))['package']
    for name, expected in packages.items():
        versions = [p['version'] for p in locked if p['name'] == name]
        if versions != [expected]:
            raise SystemExit(f'Cargo.lock: {name} does not match workspace version')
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
    result = subprocess.run([str(source.resolve()), '--version'], text=True, capture_output=True, check=True, timeout=30)
    if result.stdout.strip() != f'signal-route-analyzer {v}':
        raise SystemExit('Packaged binary version differs from manifest')
    root.mkdir(parents=True, exist_ok=True)
    archive = root / f'signal-route-analyzer-{v}-{target}.zip'
    with zipfile.ZipFile(archive, 'w', zipfile.ZIP_DEFLATED) as z:
        z.write(source, binary)
        z.write('config.example.ini', 'config.example.ini')
        z.write('README.md', 'README.md')
        z.write('assets/fonts/OFL.txt', 'licenses/NotoSansCJK-OFL.txt')
        z.write('rust/MIGRATION.md', 'rust/MIGRATION.md')
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_suffix('.zip.sha256').write_text(f'{digest}  {archive.name}\n')
    print(archive)

def validate_archive(archive, target):
    binary = 'signal-route-analyzer' + ('.exe' if target == 'windows-x64' else '')
    expected = {binary, 'README.md', 'config.example.ini', 'rust/MIGRATION.md', 'licenses/NotoSansCJK-OFL.txt'}
    if not archive.is_file() or not archive.stat().st_size:
        raise SystemExit(f'Missing or empty archive: {archive.name}')
    checksum = archive.with_suffix('.zip.sha256')
    if not checksum.is_file() or checksum.read_text(encoding='utf-8').split() != [hashlib.sha256(archive.read_bytes()).hexdigest(), archive.name]:
        raise SystemExit(f'Checksum mismatch: {archive.name}')
    try:
        with zipfile.ZipFile(archive) as z:
            members = z.infolist()
            if len(members) != len(expected) or {item.filename for item in members} != expected:
                raise SystemExit(f'Invalid archive contents: {archive.name}')
            if any(not item.file_size or item.is_dir() for item in members):
                raise SystemExit(f'Empty archive member: {archive.name}')
            if any((item.external_attr >> 16) & 0o170000 == 0o120000 for item in members):
                raise SystemExit(f'Symlink archive member: {archive.name}')
            if target != 'windows-x64' and not (z.getinfo(binary).external_attr >> 16) & 0o111:
                raise SystemExit(f'Executable permission missing: {archive.name}')
            if z.testzip() is not None:
                raise SystemExit(f'Corrupt ZIP member: {archive.name}')
    except (zipfile.BadZipFile, RuntimeError, EOFError) as error:
        raise SystemExit(f'Invalid ZIP: {archive.name}: {error}') from error
    return binary


def smoke(target, root):
    v = version()
    archive = root / f'signal-route-analyzer-{v}-{target}.zip'
    binary = validate_archive(archive, target)
    with tempfile.TemporaryDirectory(prefix='signal-package-smoke-') as temporary:
        path = Path(temporary) / binary
        with zipfile.ZipFile(archive) as z:
            path.write_bytes(z.read(binary))
        path.chmod(0o700)
        result = subprocess.run([str(path), '--version'], cwd=temporary, text=True,
                                capture_output=True, check=True, timeout=30)
        if result.stdout.strip() != f'signal-route-analyzer {v}':
            raise SystemExit('Extracted binary version differs from manifest')
    print(f'Extracted {target} package started successfully')


def verify(root):
    v = version()
    names = {f'signal-route-analyzer-{v}-{target}.zip': target for target in TARGETS}
    expected = set(names) | {n+'.sha256' for n in names}
    if not root.is_dir():
        raise SystemExit(f'Missing asset directory: {root}')
    actual = {p.name for p in root.iterdir()}
    if actual != expected or any(not p.is_file() or p.is_symlink() for p in root.iterdir()):
        raise SystemExit(f'Asset mismatch: missing={expected-actual}, unexpected={actual-expected}')
    for name, target in sorted(names.items()):
        validate_archive(root/name, target)
    print(f'Validated {len(names)} platform archives and checksums')


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('command', choices=['version', 'package', 'verify', 'smoke'])
    parser.add_argument('--target', choices=TARGETS)
    parser.add_argument('--dir', type=Path, default=Path('release'))
    args = parser.parse_args()
    if args.command == 'version': print(version())
    elif args.command in ('package', 'smoke'):
        if not args.target: parser.error('--target required')
        (package if args.command == 'package' else smoke)(args.target, args.dir)
    else: verify(args.dir)
