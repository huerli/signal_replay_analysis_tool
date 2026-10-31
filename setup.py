r"""使用 cx_Freeze 构建铁路信号进路分析器。

构建命令：python setup.py build
& E:/ProgramFiles/anaconda/envs/work/python.exe D:/df_ana_tool/setup.py build  D:\df_ana_tool\ana_histrack_v12.7\map_tool\铁路地图搜索稳定版v1.8.2.html
"""

from __future__ import annotations

import sys
from pathlib import Path

try:
    from cx_Freeze import Executable, setup
except ImportError as exc:  # pragma: no cover - 仅在构建机上执行
    raise SystemExit(
        "缺少 cx-Freeze。请先执行：python -m pip install cx-Freeze PySide6"
    ) from exc


BASE_DIR = Path(__file__).resolve().parent
APP_ICON = BASE_DIR / "assets" / {
    "win32": "signal_analyzer_icon.ico",
    "darwin": "signal_analyzer_icon.icns",
}.get(sys.platform, "signal_analyzer_icon.png")


def _patch_pyside6_hook_for_cxfreeze_81() -> None:
    """兼容 cx-Freeze 8.1.0 将 PySide6 调试资源误命名为 _debug.py。"""
    try:
        import cx_Freeze.hooks._pyside6_ as pyside6_hook
    except ImportError:
        return

    original = getattr(pyside6_hook, "get_resource_file_path", None)
    if original is None:
        # cx-Freeze 8.2+ 已不再使用这个资源查找接口。
        return

    def get_resource_file_path(dirname, name, ext):
        path = original(dirname, name, ext)
        if path is None and str(name).lower() == "debug" and str(ext) == ".py":
            candidate = Path(pyside6_hook.__file__).resolve().parent / "_debug.py"
            if candidate.is_file():
                return candidate
        return path

    pyside6_hook.get_resource_file_path = get_resource_file_path


_patch_pyside6_hook_for_cxfreeze_81()

setup(
    name="signal-route-analyzer",
    version="1.0.0",
    description="铁路信号进路分析器",
    options={
        "build_exe": {
            "build_exe": str(BASE_DIR / "signal_route_gui_build_v0.1"),
            "include_msvcr": True,
            "includes": [
                "PySide6.QtWidgets",
                "PySide6.QtCore",
                "PySide6.QtGui",
                "signal_route_extractor",
                "signal_route_map",
                "raw_signal_decode",
                "interop_record",
                "full_signal_table",
                "map_digit_relation",
                "tyd_digit_parser",
                "export_digit_code_map",
            ],
            "excludes": [
                "PyQt5",
                "tkinter",
                "PySide6.Qt3DAnimation",
                "PySide6.Qt3DCore",
                "PySide6.Qt3DExtras",
                "PySide6.Qt3DInput",
                "PySide6.Qt3DLogic",
                "PySide6.Qt3DRender",
                "PySide6.QtBluetooth",
                "PySide6.QtCharts",
                "PySide6.QtDataVisualization",
                "PySide6.QtDesigner",
                "PySide6.QtGraphs",
                "PySide6.QtHelp",
                "PySide6.QtLocation",
                "PySide6.QtMultimedia",
                "PySide6.QtNetworkAuth",
                "PySide6.QtNfc",
                "PySide6.QtPdf",
                "PySide6.QtPositioning",
                "PySide6.QtPrintSupport",
                "PySide6.QtQml",
                "PySide6.QtQuick",
                "PySide6.QtRemoteObjects",
                "PySide6.QtScxml",
                "PySide6.QtSensors",
                "PySide6.QtSerialBus",
                "PySide6.QtSerialPort",
                "PySide6.QtSql",
                "PySide6.QtTest",
                "PySide6.QtTextToSpeech",
                "PySide6.QtUiTools",
                "PySide6.QtWebChannel",
                "PySide6.QtWebEngineCore",
                "PySide6.QtWebEngineQuick",
                "PySide6.QtWebEngineWidgets",
                "PySide6.QtWebSockets",
                "PySide6.QtWebView",
                "PySide6.QtXml",
            ],
            "include_files": [
                (
                    str(BASE_DIR / "assets"),
                    "assets",
                ),
                (
                    str(BASE_DIR / "requirements_signal_gui.txt"),
                    "requirements_signal_gui.txt",
                ),
                (
                    str(BASE_DIR / "config.ini"),
                    "config.ini",
                ),
            ],
        }
    },
    executables=[
        Executable(
            str(BASE_DIR / "signal_route_gui.py"),
            target_name="signal_route_analyzer.exe",
            base="gui" if sys.platform == "win32" else None,
            icon=str(APP_ICON),
        )
    ],
)
