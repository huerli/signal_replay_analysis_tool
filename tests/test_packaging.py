"""验证分发包的完整性、平台命名及 Unix 权限。"""
import hashlib
import os
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from scripts import package_signal_replay_nuitka as packaging


class PackagingTests(unittest.TestCase):
    def test_standalone_archives_include_libraries_resources_and_version(self):
        for target in ("windows", "linux", "macos"):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                dist = root / 'standalone' / 'signal_route_gui.dist'
                dist.mkdir(parents=True)
                executable = dist / ('signal_route_analyzer.exe' if target == 'windows'
                                     else 'signal_route_analyzer')
                executable.write_bytes(b'compiled application')
                executable.chmod(0o755)
                (dist / 'Qt-library').write_bytes(b'library')
                config = root / 'example.ini'
                config.write_text('[Endpoints]\n', encoding='utf-8')
                with patch.multiple(packaging, BUILD_ROOT=root,
                                    RELEASE_DIRECTORY=root / 'release',
                                    PROFILE=packaging.np.PROFILES[target],
                                    DATA_DIRECTORIES=(),
                                    DATA_FILES=((config, Path('config.ini')),)), \
                        patch.object(packaging.platform, 'machine', return_value='AMD64'):
                    archive = packaging.prepare_release(executable, mode='standalone', version='1.2.3')
                self.assertIn(f'{target}-x64_standalone', archive.name)
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                self.assertEqual(archive.with_name(archive.name + '.sha256').read_text().split()[0], digest)
                if target == 'windows':
                    with zipfile.ZipFile(archive) as handle:
                        names = handle.namelist()
                        version = handle.read(next(n for n in names if n.endswith('/version.txt')))
                else:
                    with tarfile.open(archive) as handle:
                        names = handle.getnames()
                        member = next(m for m in handle.getmembers() if m.name.endswith('/signal_route_analyzer'))
                        self.assertTrue(member.mode & 0o111)
                        version = handle.extractfile(next(n for n in names if n.endswith('/version.txt'))).read()
                self.assertEqual(version, b'1.2.3\n')
                for suffix in ('/Qt-library', '/config.ini'):
                    self.assertTrue(any(name.endswith(suffix) for name in names))

    @unittest.skipIf(os.name == "nt", "Unix 分发包符号链接检查")
    def test_macos_bundle_preserves_symlinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app = root / 'onefile' / 'signal_route_gui.app'
            app.mkdir(parents=True)
            (app / 'library').write_bytes(b'library')
            (app / 'link').symlink_to('library')
            with patch.multiple(packaging, BUILD_ROOT=root,
                                RELEASE_DIRECTORY=root / 'release',
                                PROFILE=packaging.np.PROFILES['macos'],
                                DATA_DIRECTORIES=(), DATA_FILES=()), \
                    patch.object(packaging.platform, 'machine', return_value='arm64'):
                archive = packaging.prepare_release(app, mode='onefile', version='1.2.3')
            with tarfile.open(archive) as handle:
                link = next(m for m in handle.getmembers() if m.name.endswith('/link'))
                self.assertTrue(link.issym())
                self.assertEqual(link.linkname, 'library')

    def test_non_native_target_is_rejected(self):
        with patch.object(packaging.np, 'native_target', return_value='linux'):
            with self.assertRaisesRegex(SystemExit, '无法交叉编译'):
                packaging.np.resolve_target('windows')

    def test_invalid_version_is_rejected_before_build(self):
        with patch('sys.argv', ['package', '--version', '../unsafe']):
            with self.assertRaises(SystemExit) as error:
                packaging.parse_args()
            self.assertEqual(error.exception.code, 2)
