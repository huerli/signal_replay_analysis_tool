"""Offline release regression checks; no GitHub credentials or network required."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import rust_release as release
import publish_rust_release as publish

SOURCE = Path(__file__).resolve().parents[1]


class ReleaseChecks(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        previous = Path.cwd()
        os.chdir(self.directory.name)
        self.addCleanup(os.chdir, previous)
        self.env = patch.dict(os.environ, {'GITHUB_REF': '', 'RELEASE_PUBLISH_REQUESTED': ''})
        self.env.start()
        self.addCleanup(self.env.stop)
        self.output = contextlib.redirect_stdout(io.StringIO())
        self.output.__enter__()
        self.addCleanup(self.output.__exit__, None, None, None)
        for file in ['rust/Cargo.toml', 'rust/Cargo.lock', 'rust/core/Cargo.toml',
                     'rust/app/Cargo.toml', 'rust/updater/Cargo.toml']:
            path = Path(file)
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(SOURCE/file, path)
        self.version = release.version()
        self.root = Path('release')
        self.root.mkdir()
        for target in release.TARGETS:
            self.make_archive(target)

    def archive(self, target='linux-x64'):
        return self.root/f'signal-route-analyzer-{self.version}-{target}.zip'

    def checksum(self, archive):
        archive.with_suffix('.zip.sha256').write_text(
            f'{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n', encoding='utf-8')

    def make_archive(self, target='linux-x64', empty=False, duplicate=False, executable=True, symlink=False):
        path = self.archive(target)
        binary = 'signal-route-analyzer' + ('.exe' if target == 'windows-x64' else '')
        with zipfile.ZipFile(path, 'w') as z:
            for name in [binary, 'README.md', 'config.example.ini', 'rust/MIGRATION.md', 'licenses/NotoSansCJK-OFL.txt']:
                info = zipfile.ZipInfo(name)
                info.create_system = 3
                mode = 0o100755 if name == binary and executable else 0o100644
                if name == binary and symlink:
                    mode = 0o120777
                info.external_attr = mode << 16
                z.writestr(info, b'' if empty and name == 'README.md' else b'nonempty-fixture')
            if duplicate:
                z.writestr('README.md', b'duplicate')
        self.checksum(path)
        return path

    def test_complete_assets(self):
        release.verify(self.root)

    def test_checksum_corruption(self):
        self.archive().with_suffix('.zip.sha256').write_text('wrong', encoding='utf-8')
        with self.assertRaisesRegex(SystemExit, 'Checksum'):
            release.verify(self.root)

    def test_missing_or_unexpected_asset(self):
        (self.root/'extra.zip').write_bytes(b'extra')
        with self.assertRaisesRegex(SystemExit, 'Asset mismatch'):
            release.verify(self.root)
        (self.root/'extra.zip').unlink()
        self.archive().unlink()
        with self.assertRaisesRegex(SystemExit, 'Asset mismatch'):
            release.verify(self.root)

    def test_duplicate_zip_entry(self):
        with self.assertWarns(UserWarning):
            self.make_archive(duplicate=True)
        with self.assertRaisesRegex(SystemExit, 'Invalid archive contents'):
            release.verify(self.root)

    def test_empty_member(self):
        self.make_archive(empty=True)
        with self.assertRaisesRegex(SystemExit, 'Empty archive member'):
            release.verify(self.root)

    def test_missing_execution_permission(self):
        self.make_archive(executable=False)
        with self.assertRaisesRegex(SystemExit, 'Executable permission'):
            release.verify(self.root)

    def test_symlink_rejected(self):
        self.make_archive(symlink=True)
        with self.assertRaisesRegex(SystemExit, 'Symlink'):
            release.verify(self.root)

    def test_zip_crc_checked_even_with_matching_sha256(self):
        path = self.archive()
        data = path.read_bytes().replace(b'nonempty-fixture', b'corruptedfixture', 1)
        path.write_bytes(data)
        self.checksum(path)
        with self.assertRaisesRegex(SystemExit, 'ZIP|Corrupt'):
            release.verify(self.root)

    def test_version_tag_must_match(self):
        with patch.dict(os.environ, {'GITHUB_REF': 'refs/tags/v0.0.0'}):
            with self.assertRaisesRegex(SystemExit, 'Tag does not match'):
                release.version()

    def test_manual_publish_requires_tag(self):
        with patch.dict(os.environ, {'GITHUB_REF': 'refs/heads/main', 'RELEASE_PUBLISH_REQUESTED': 'true'}):
            with self.assertRaisesRegex(SystemExit, 'requires selecting a version tag'):
                release.version()
        with patch.dict(os.environ, {'GITHUB_REF': f'refs/tags/v{self.version}', 'RELEASE_PUBLISH_REQUESTED': 'true'}):
            self.assertEqual(release.version(), self.version)

    def test_lockfile_version_must_match(self):
        path = Path('rust/Cargo.lock')
        path.write_text(path.read_text().replace(
            f'name = "signal-replay-core"\nversion = "{self.version}"',
            'name = "signal-replay-core"\nversion = "0.0.0"'), encoding='utf-8')
        with self.assertRaisesRegex(SystemExit, 'Cargo.lock'):
            release.version()

    def test_smoke_uses_extracted_executable_and_timeout(self):
        def execute(args, **kwargs):
            self.assertEqual(Path(args[0]).read_bytes(), b'nonempty-fixture')
            self.assertEqual(Path(kwargs['cwd']), Path(args[0]).parent)
            self.assertEqual(args[1:], ['--version'])
            self.assertEqual(kwargs['timeout'], 30)
            return type('Result', (), {'stdout': f'signal-route-analyzer {self.version}'})()
        with patch.object(release.subprocess, 'run', side_effect=execute):
            release.smoke('linux-x64', self.root)

    def run_publication(self, public=False, corrupt_download=False, wrong_commit=False):
        calls = []
        state = {'public': public}
        assets = [{'name': p.name, 'size': p.stat().st_size} for p in self.root.iterdir()]
        def api(path, method='GET', payload=None):
            calls.append((path, method))
            if '/git/ref/' in path:
                return {'object': {'type': 'tag', 'sha': 'annotated'}}
            if '/git/tags/' in path:
                return {'object': {'type': 'commit', 'sha': 'other' if wrong_commit else 'commit'}}
            if method == 'PATCH':
                state['public'] = True
            return {'id': 42, 'draft': not state['public'], 'prerelease': False,
                    'assets': assets, 'html_url': 'https://example.invalid/release'}
        def command(args, **kwargs):
            if args[2] == 'download':
                destination = Path(args[-1])
                for p in self.root.iterdir():
                    shutil.copyfile(p, destination/p.name)
                if corrupt_download:
                    path = destination/self.archive().name
                    with zipfile.ZipFile(path) as z:
                        members = [(i, z.read(i.filename)) for i in z.infolist()]
                    with zipfile.ZipFile(path, 'w') as z:
                        for info, data in members:
                            z.writestr(info, data.replace(b'nonempty', b'modified'))
                    self.checksum(path)
        with patch.dict(os.environ, {'GH_REPO': 'owner/repo', 'RELEASE_TAG': f'v{self.version}', 'GITHUB_SHA': 'commit'}), \
             patch.object(publish, 'api', side_effect=api), \
             patch.object(publish.subprocess, 'run', side_effect=command):
            if public or corrupt_download or wrong_commit:
                with self.assertRaises(SystemExit):
                    publish.main()
                self.assertFalse(any(method == 'PATCH' for _, method in calls))
            else:
                publish.main()
                self.assertTrue(state['public'])

    def test_publish_after_download_verification(self):
        self.run_publication()

    def test_public_release_is_immutable(self):
        self.run_publication(public=True)

    def test_remote_tag_must_point_to_build_commit(self):
        self.run_publication(wrong_commit=True)

    def test_rehashed_download_cannot_replace_original_build(self):
        self.run_publication(corrupt_download=True)


if __name__ == '__main__':
    unittest.main()
