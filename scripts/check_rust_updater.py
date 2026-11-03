#!/usr/bin/env python3
"""Exercise Linux update-helper rollback after a real GUI initialization failure."""
import argparse
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path, required=True)
    args = parser.parse_args()
    if os.name != 'posix' or not Path('/bin/sh').is_file():
        raise SystemExit('This failure-injection smoke check requires Linux /bin/sh')
    with tempfile.TemporaryDirectory(prefix='signal-updater-smoke-') as folder:
        root = Path(folder)
        staged = root / 'new' / 'signal-route-analyzer'
        staged.parent.mkdir()
        shutil.copy2(args.binary.resolve(), staged)
        installed = root / 'installed-app'
        restored = root / 'restored'
        original = '#!/bin/sh\nprintf restored > ' + shlex.quote(str(restored)) + '\n'
        installed.write_text(original)
        installed.chmod(0o700)
        env = os.environ.copy()
        env.update(DISPLAY='invalid-display', WAYLAND_DISPLAY='invalid-wayland',
                   XDG_DATA_HOME=str(root/'data'), XDG_RUNTIME_DIR=str(root/'runtime'))
        result = subprocess.run([str(staged), '--install-update', str(installed), '2147483647'],
                                env=env, cwd=root, capture_output=True, text=True, timeout=30)
        deadline = time.monotonic() + 5
        while not restored.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        assert installed.read_text() == original, ('Old executable was not restored', result.stderr)
        assert restored.read_text() == 'restored', ('Restored application was not restarted', result.stderr)
        assert not installed.with_suffix('.update-backup').exists()
        assert staged.with_suffix('.update-error.txt').is_file(), result.stderr
        print('Update helper: GUI startup failure restored and restarted the original executable')

if __name__ == '__main__':
    main()
