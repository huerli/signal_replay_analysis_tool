#!/usr/bin/env python3
"""Install a UTF-8 Linux desktop launcher using the current Python environment."""
import os
from pathlib import Path
import sys

APP_ID = 'teee-signal-route-analyzer'


def install() -> Path:
    root = Path(__file__).resolve().parent.parent
    data_home = Path(os.environ.get('XDG_DATA_HOME', Path.home() / '.local/share'))
    target = data_home / 'applications' / f'{APP_ID}.desktop'
    target.parent.mkdir(parents=True, exist_ok=True)

    def quote(value: str) -> str:
        value = value.replace('\\', '\\\\').replace('"', '\\"').replace('`', '\\`').replace('$', '\\$')
        return '"' + value.replace('%', '%%') + '"'

    target.write_text(
        '[Desktop Entry]\nType=Application\n'
        'Name=铁路信号进路分析器\n'
        f'Exec={quote(sys.executable)} {quote(str(root / "signal_route_gui.py"))}\n'
        f'Path={root}\n'
        f'Icon={root / "assets/signal_analyzer_icon.png"}\n'
        f'StartupWMClass={APP_ID}\n'
        'Terminal=false\nCategories=Science;Utility;\n', encoding='utf-8',
    )
    return target


if __name__ == '__main__':
    print(install())
