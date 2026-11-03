#!/usr/bin/env python3
"""铁路信号进路分析器 - PySide6 图形界面。"""

from __future__ import annotations

import csv
import html
import json
import os
import sys
import traceback
import time
from argparse import Namespace
from datetime import datetime
from pathlib import Path
from typing import Any
from urllib.parse import urlencode
from urllib.request import urlopen

try:
    from PySide6.QtCore import QDateTime, QSettings, QSize, Qt, QThread, QTimer, QUrl, Signal
    from PySide6.QtGui import QColor, QDesktopServices, QFont, QFontDatabase, QIcon, QStandardItem, QStandardItemModel
    from PySide6.QtWidgets import (
        QAbstractSpinBox, QApplication, QButtonGroup, QCheckBox, QComboBox, QCompleter, QDateTimeEdit, QFileDialog, QFormLayout, QFrame,
        QGridLayout, QGroupBox, QHBoxLayout, QHeaderView, QLabel, QLineEdit,
        QMainWindow, QMessageBox, QProgressBar, QPushButton, QRadioButton, QScrollArea,
        QSizePolicy, QSpinBox, QSplitter, QStackedWidget, QStyle, QTableView, QTabWidget,
        QTextBrowser, QToolButton, QVBoxLayout, QWidget,
    )
except ImportError as exc:  # pragma: no cover - 为未安装 Qt 的机器提供明确提示
    raise SystemExit(
        "缺少 PySide6。请先执行：python -m pip install -r requirements_signal_gui.txt"
    ) from exc

try:
    from signal_route_extractor import (
        analyze, history_signal_time_chunks, history_signal_time_window,
        load_history_signal_endpoints, resolve_map_path,
    )
    from signal_route_map import RouteMapPanel, load_station_features, prepare_frame_state_maps
    from full_signal_table import FullSignalTable
except ImportError as exc:
    raise SystemExit("找不到分析或地图模块，请将 signal_route_*.py 放在同一目录。") from exc


APP_TITLE = "铁路信号进路分析器"
APP_ID = "teee-signal-route-analyzer"
ORG_NAME = "TEEE"
WINDOWS_APP_USER_MODEL_ID = "TEEE.SignalRouteAnalyzer"
STATION_LOOKUP_API = "http://teeechina.xicp.net:10007/gis/v2/railway/fuzzySearchByName"
SIDE_PANEL_WIDTH = 430

SIGNAL_SOURCE_OPTIONS = {
    "signal_api": (
        "信号回放接口 · 设备 / 进路回放",
        "支持信号、道岔、区段回放和进路分析。\n选择局点与时间范围，无需本地日志或码位配置。",
    ),
    "yd": (
        "信号服务日志 · 设备 / 进路回放",
        "支持信号、道岔、区段回放和进路分析。\n读取 replayYDSignal 日志，需要数据库码位或离线码位缓存。",
    ),
    "tdcs": (
        "TDCS 日志 · 设备 / 进路回放",
        "支持信号、道岔、区段回放和进路分析。\n读取 update cache 状态日志，需要数据库码位或离线码位缓存。",
    ),
    "whole_pack_hex": (
        "互通完整报文 · 全量 / 变化回放",
        "支持信号、道岔、区段回放、码位矩阵及变化包明细；暂不生成进路分析。\n使用 whole_pack_hex 全量和变化包，需要站场 JSON 或 Digit INI。",
    ),
    "record": (
        "Record 全量日志 · 快照回放",
        "支持全量时刻的信号、道岔、区段回放及码位矩阵；暂不生成进路分析。\n需要站场 JSON 或 Digit INI，快照之间保持上一时刻状态。",
    ),
}


SIGNAL_SOURCE_OPTIONS["log_replay"] = (
    "日志回放 · TDCS / 互通报文 / Record",
    "选择日志后自动识别格式。TDCS 支持设备及进路分析；互通报文、Record 支持设备回放和码位矩阵。",
)


def detect_replay_log_source(paths) -> str:
    """Inspect a bounded prefix of each log; never guess from a filename."""
    formats = set()
    for path in paths:
        try:
            with Path(path).open("rb") as handle:
                prefix = handle.read(4 * 1024 * 1024)
            try:
                text = prefix.decode("utf-8-sig")
            except UnicodeDecodeError:
                text = prefix.decode("gb18030", errors="replace")
        except OSError:
            continue
        for line in text.splitlines():
            if line.lstrip().startswith("搜索内容"):
                continue
            if "whole_pack_hex:" in line:
                formats.add("whole_pack_hex")
            if "收到监测互联互通全量数据包:" in line:
                formats.add("record")
            if "update cache." in line and "staCode:" in line:
                formats.add("tdcs")
    if len(formats) > 1:
        raise ValueError("所选日志包含多种格式，请按 TDCS、互通报文、Record 分批回放")
    return next(iter(formats), "log_replay")


def application_icon_path() -> Path:
    """返回开发环境或 cx_Freeze 构建目录中的应用图标。"""
    base_dir = (
        Path(sys.executable).resolve().parent
        if getattr(sys, "frozen", False)
        else Path(__file__).resolve().parent
    )
    suffix = ".ico" if sys.platform == "win32" else ".png"
    return base_dir / "assets" / f"signal_analyzer_icon{suffix}"


def configure_windows_app_identity() -> None:
    """让任务栏将应用识别为独立程序，而不是 python.exe。"""
    if sys.platform != "win32":
        return
    try:
        import ctypes

        ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID(
            WINDOWS_APP_USER_MODEL_ID
        )
    except (AttributeError, OSError):
        # 老版本 Windows 或精简运行环境不支持时，Qt 仍可正常启动。
        pass


def configure_chinese_font(app: QApplication) -> None:
    """显式加载 Windows 中文字体，兼容精简运行时和打包环境。"""
    candidates = [
        Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts" / "msyh.ttc",
        Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts" / "msyhbd.ttc",
        Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts" / "Deng.ttf",
        Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts" / "simsun.ttc",
    ]
    loaded: list[str] = []
    for path in candidates:
        if path.is_file():
            font_id = QFontDatabase.addApplicationFont(str(path))
            if font_id >= 0:
                loaded.extend(QFontDatabase.applicationFontFamilies(font_id))
    family = next((x for x in ("Microsoft YaHei UI", "Microsoft YaHei", "DengXian", "SimSun")
                   if x in loaded or x in QFontDatabase.families()), app.font().family())
    app.setFont(QFont(family, 10))

APP_STYLE = r"""
QWidget {
    color: #1e293b;
    font-family: "Microsoft YaHei UI", "Microsoft YaHei", sans-serif;
    font-size: 13px;
}
QMainWindow, QWidget#root { background: #f3f6fa; }
QFrame#topBar {
    background: #0f2744;
    border: none;
}
QLabel#appTitle { color: #ffffff; font-size: 22px; font-weight: 700; }
QLabel#appSubtitle { color: #a9bfd4; font-size: 12px; }
QLabel#brandMark {
    color: #ffffff; background: #13a6a6; border-radius: 10px;
    font-size: 18px; font-weight: 800;
}
QFrame#sidePanel, QFrame#contentCard, QFrame#metricCard {
    background: #ffffff;
    border: 1px solid #dfe7ef;
    border-radius: 10px;
}
QLabel#sectionTitle { color: #0f2744; font-size: 15px; font-weight: 700; }
QLabel#sectionHint, QLabel#muted { color: #718096; font-size: 11px; }
QLabel#metricValue { color: #0f2744; font-size: 26px; font-weight: 700; }
QLabel#metricTitle { color: #64748b; font-size: 12px; }
QLineEdit, QComboBox, QDateTimeEdit, QSpinBox {
    min-height: 34px; padding: 0 10px;
    background: #fbfdff; border: 1px solid #ccd8e4; border-radius: 6px;
    selection-background-color: #13a6a6;
}
QLineEdit:focus, QComboBox:focus, QDateTimeEdit:focus, QSpinBox:focus {
    border: 1px solid #159b9b; background: #ffffff;
}
QLineEdit:disabled { background: #eef2f6; color: #94a3b8; }
QPushButton {
    min-height: 34px; padding: 0 14px; border-radius: 6px;
    border: 1px solid #c9d5e1; background: #ffffff; color: #24405c; font-weight: 600;
}
QPushButton:hover { background: #f0f7f7; border-color: #13a6a6; }
QPushButton:pressed { background: #e2f2f2; }
QPushButton#primaryButton {
    min-height: 42px; color: #ffffff; background: #087f80;
    border: 1px solid #087f80; font-size: 14px; font-weight: 700;
}
QPushButton#primaryButton:hover { background: #096e70; }
QPushButton#primaryButton:disabled { background: #9ab5b7; border-color: #9ab5b7; }
QToolButton {
    min-width: 34px; min-height: 34px; border: 1px solid #ccd8e4;
    border-radius: 6px; background: #f8fafc;
}
QToolButton:hover { background: #edf7f7; border-color: #13a6a6; }
QGroupBox {
    margin-top: 12px; padding-top: 12px; border: 1px solid #dfe7ef;
    border-radius: 8px; font-weight: 700; color: #38516a;
}
QGroupBox::title { subcontrol-origin: margin; left: 12px; padding: 0 5px; }
QGroupBox::indicator { width: 15px; height: 15px; }
QTabWidget::pane { border: none; background: #ffffff; }
QTabBar::tab {
    min-width: 92px; min-height: 36px; padding: 0 10px;
    color: #64748b; background: transparent; border: none;
}
QTabBar::tab:selected { color: #087f80; font-weight: 700; border-bottom: 3px solid #13a6a6; }
QTabBar::tab:hover { color: #0f2744; background: #f2f7fa; }
QTableView {
    border: none; background: #ffffff; alternate-background-color: #f7fafc;
    gridline-color: #e7edf3; selection-background-color: #d8eeee;
    selection-color: #12334d;
}
QTableView::item { padding: 6px; border-bottom: 1px solid #edf1f5; }
QHeaderView::section {
    background: #edf3f7; color: #38516a; border: none;
    border-right: 1px solid #dbe4ec; padding: 8px; font-weight: 700;
}
QTextBrowser {
    background: #f8fafc; border: 1px solid #dde6ee; border-radius: 7px;
    padding: 8px; color: #334155;
}
QProgressBar {
    height: 8px; border: none; border-radius: 4px; background: #dfe8ee; text-align: center;
}
QProgressBar::chunk { background: #13a6a6; border-radius: 4px; }
QScrollBar:vertical { width: 10px; background: #eef2f6; }
QScrollBar::handle:vertical { background: #bdcad5; min-height: 28px; border-radius: 5px; }
QScrollBar::handle:vertical:hover { background: #91a6b8; }
"""


FIELD_TITLES = {
    "packet_time": "报文时间", "bit_position": "零基码位", "device_name": "设备/码位名称",
    "record_index": "包内记录序号", "raw_value": "原始状态值", "logical_value": "逻辑值",
    "state": "状态", "digit_index": "Digit序号", "digit_ad": "Digit AD",
    "point_type": "Digit类型", "unit": "单元", "inverted": "取反标记", "line": "来源行",
    "route_id": "进路唯一编码", "route_sequence": "序号", "station_code": "站场码",
    "station_name": "站场", "signal_source": "信号源", "route_mode": "进路类型",
    "open_signal_aspect": "开放灯位", "open_signal": "始端信号", "open_signal_code": "信号编码",
    "approach_track_circuits": "始端外方接近区段", "approach_track_circuit_codes": "接近区段编码",
    "open_time": "进路最全/开放时间", "close_time": "进路结束时间", "end_signals": "终端信号",
    "end_signal_codes": "终端编码", "end_reason": "终点未识别原因", "via_signals": "接续信号",
    "route_set_start_time": "开始办理时间", "route_before_time": "完整开放前时刻",
    "route_full_open_time": "进路最全时刻", "route_after_time": "开放后/首次走行时刻",
    "route_release_start_time": "开始解锁时间", "route_end_time": "本批全部关闭时间",
    "route_group_signal_count": "同批信号数", "route_full_open_signal_count": "最全时开放信号数",
    "complete_route_ids": "完整进路所含基本进路", "complete_route_segment_count": "基本进路段数",
    "complete_signal_chain": "完整进路信号链", "complete_signal_chain_codes": "完整信号链编码",
    "complete_track_circuits": "完整进路轨道链", "complete_track_circuit_codes": "完整轨道链编码",
    "complete_required_switches": "完整进路道岔条件", "complete_required_switch_codes": "完整道岔条件编码",
    "complete_end_signals": "完整进路终端信号", "complete_end_signal_codes": "完整进路终端编码",
    "complete_end_reason": "完整进路终点未识别原因",
    "complete_route_full_open_time": "完整进路最全时刻", "complete_route_end_time": "完整进路结束时间",
    "via_signal_codes": "接续信号编码", "signal_chain": "完整信号链",
    "signal_chain_codes": "完整信号链编码", "track_circuits": "轨道电路路径",
    "track_circuit_codes": "轨道电路编码", "required_switches": "道岔条件",
    "required_switch_codes": "道岔条件编码", "occupied_sequence": "实际占用序列",
    "evidence_track_codes": "占用证据编码", "evidence_times": "占用证据时间",
    "matched_occupancy_count": "占用匹配数", "candidate_count": "候选数",
    "route_kind": "判定", "confidence": "可信度", "notes": "说明",
    "time": "时间", "object_name": "设备名称", "object_code": "地图编码", "index": "码位序号",
    "raw_old_value": "原始前值", "raw_new_value": "原始后值",
    "old_value": "原值", "new_value": "新值", "old_state": "原状态", "new_state": "新状态",
    "category": "异常类别", "detail": "异常详情",
    "map_type": "要素类型", "map_code": "地图编码", "map_name": "要素名称",
    "relation_count": "映射总数", "primary_count": "主状态数",
    "primary_digit_names": "程序主映射名称", "primary_bit_positions": "程序主码位",
    "primary_digit_addresses": "Digit AD地址", "condll_references": "CONDLL引用及地址",
    "condll_source_line": "CONDLL来源行", "severity": "级别", "point": "相关码位",
    "device_name": "码位/设备名称",
    "end_time": "监测区间结束时间",
    "condll_names": "CONDLL物理引用", "condll_logic_names": "CONDLL逻辑引用",
    "condll_ref_count": "CONDLL引用数", "mapping_status": "核对状态",
    "mapping_note": "核对说明", "map_function_type": "信号功能类型",
    "map_attach": "信号附属属性",
    "source_file": "来源文件", "source_line": "来源行", "sequence": "完整性编号",
    "source_ip": "来源IP", "source_port": "来源端口",
    "whole_pack_hex": "被丢弃原始报文", "kept_source": "采用消息来源",
    "kept_whole_pack_hex": "采用原始报文", "reason": "丢弃原因",
    "element_type": "要素类型", "element_code": "要素编码", "element_name": "要素名称",
    "role": "参与角色", "required_state": "要求状态", "evidence_time": "证据时间",
}

TABLE_FILES = {
    "进路分析": "route_events.csv",
    "信号事件": "signal_events.csv",
    "道岔事件": "switch_events.csv",
    "轨道事件": "track_events.csv",
    "要素映射": "element_mapping.csv",
    "异常检测": "anomalies.csv",
    "丢弃消息": "discarded_messages.csv",
    "变化包状态": "change_events.csv",
}
ROUTE_TABLE_FIELDS = (
    "route_sequence",
    "station_name",
    "complete_signal_chain",
    "route_mode",
    "complete_route_full_open_time",
    "complete_end_signals",
    "occupied_sequence",
    "route_kind",
    "confidence",
)
RESULT_TABLE_PAGE_SIZE = 500


class NoWheelComboBox(QComboBox):
    """忽略滚轮切换，并将事件留给外层滚动区域。"""

    def wheelEvent(self, event: Any) -> None:
        event.ignore()


class NoWheelSpinBox(QSpinBox):
    """忽略滚轮调值，并将事件留给外层滚动区域。"""

    def wheelEvent(self, event: Any) -> None:
        event.ignore()


class CurrentDateTimeEdit(QDateTimeEdit):
    """清空时间时自动恢复为当前时间。"""

    def __init__(self, value: QDateTime, parent: QWidget | None = None):
        super().__init__(value, parent)
        self.reset_action = self.lineEdit().addAction(
            self.style().standardIcon(QStyle.StandardPixmap.SP_DialogCloseButton),
            QLineEdit.ActionPosition.TrailingPosition,
        )
        self.reset_action.setToolTip("清除并使用当前时间")
        self.reset_action.triggered.connect(self._set_current_datetime)
        self.editingFinished.connect(self._restore_current_if_empty)

    def wheelEvent(self, event: Any) -> None:
        event.ignore()

    def _set_current_datetime(self) -> None:
        self.setDateTime(QDateTime.currentDateTime())

    def _restore_current_if_empty(self, *_args: Any) -> None:
        if not self.lineEdit().text().strip():
            self._set_current_datetime()

    def keyPressEvent(self, event: Any) -> None:
        edit = self.lineEdit()
        all_selected = (
            edit.selectionStart() == 0
            and len(edit.selectedText()) == len(edit.text())
        )
        if event.key() == Qt.Key.Key_Delete or (
                event.key() == Qt.Key.Key_Backspace and all_selected):
            self._set_current_datetime()
            edit.deselect()
            event.accept()
            return
        super().keyPressEvent(event)


class MetricCard(QFrame):
    def __init__(self, title: str, color: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.setObjectName("metricCard")
        self.setMinimumHeight(92)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(16, 13, 16, 12)
        layout.setSpacing(3)
        top = QHBoxLayout()
        self.title_label = QLabel(title)
        self.title_label.setObjectName("metricTitle")
        dot = QLabel()
        dot.setFixedSize(9, 9)
        dot.setStyleSheet(f"background:{color};border-radius:4px;")
        top.addWidget(self.title_label)
        top.addStretch()
        top.addWidget(dot)
        layout.addLayout(top)
        self.value_label = QLabel("—")
        self.value_label.setObjectName("metricValue")
        layout.addWidget(self.value_label)

    def set_value(self, value: Any) -> None:
        self.value_label.setText(f"{value:,}" if isinstance(value, int) else str(value))


def _resolve_row(rows: list[dict[str, str]], model: QStandardItemModel, row_index: int) -> dict[str, str] | None:
    if row_index < 0 or row_index >= model.rowCount():
        return None
    item = model.item(row_index, 0)
    if item is None:
        return None
    source_index = item.data(Qt.ItemDataRole.UserRole)
    if not isinstance(source_index, int) or not 0 <= source_index < len(rows):
        return None
    return rows[source_index]


class ResultTable(QWidget):
    rowSelected = Signal(dict)
    rowActivated = Signal(dict)
    deviceActivated = Signal(dict)

    def __init__(self, name: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.name = name
        self.rows: list[dict[str, str]] = []
        self.headers: list[str] = []
        self.table_headers: list[str] = []
        self.model = QStandardItemModel(self)
        self.proxy_rows: list[int] = []
        self.loaded_count = 0
        self.pending_csv_path: Path | None = None

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 8, 0, 0)
        layout.setSpacing(8)
        if name == "要素映射":
            hint = QLabel("Digit模式：对照地图、Digit与同目录CONDLL。物理引用核对名称和AD；逻辑引用单独标记。点击要素名称定位，选中行查看完整引用（码位从0起）。")
            hint.setWordWrap(True)
            hint.setObjectName("muted")
            layout.addWidget(hint)
        toolbar = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText("搜索当前表格…")
        self.search.setClearButtonEnabled(True)
        self.search.textChanged.connect(self.apply_filter)
        toolbar.addWidget(self.search, 1)
        self.kind_filter = QComboBox()
        self.kind_filter.addItems(["全部判定", "实际走行进路", "候选进路", "未解析"])
        if name == "要素映射":
            self.kind_filter.clear()
            self.kind_filter.addItems(["全部状态", "需核对", "一致", "物理引用覆盖（有补充）", "未核验"])
        elif name == "异常检测":
            self.kind_filter.clear()
            self.kind_filter.addItem("全部类别")
        self.kind_filter.currentTextChanged.connect(self.apply_filter)
        self.kind_filter.setVisible(name in {"进路分析", "要素映射", "异常检测"})
        toolbar.addWidget(self.kind_filter)
        self.count_label = QLabel("0 条")
        self.count_label.setObjectName("muted")
        toolbar.addWidget(self.count_label)
        self.load_more_button = QPushButton("加载更多")
        self.load_more_button.setVisible(False)
        self.load_more_button.clicked.connect(self.load_more)
        toolbar.addWidget(self.load_more_button)
        self.copy_button = QPushButton("复制整条记录")
        self.copy_button.setEnabled(False)
        self.copy_button.setVisible(name in {"进路分析", "要素映射", "异常检测"})
        self.copy_button.clicked.connect(self.copy_current_row)
        toolbar.addWidget(self.copy_button)
        layout.addLayout(toolbar)

        splitter = QSplitter(Qt.Orientation.Vertical)
        self.table = QTableView()
        self.table.setModel(self.model)
        self.table.setAlternatingRowColors(True)
        self.table.setSelectionBehavior(QTableView.SelectionBehavior.SelectRows)
        self.table.setSelectionMode(QTableView.SelectionMode.SingleSelection)
        self.table.setSortingEnabled(True)
        self.table.verticalHeader().setVisible(False)
        self.table.horizontalHeader().setStretchLastSection(True)
        self.table.horizontalHeader().setMinimumSectionSize(80)
        self.table.selectionModel().selectionChanged.connect(self.show_detail)
        self.table.clicked.connect(self._activate_device_cell)
        self.table.doubleClicked.connect(self._activate_current)
        self.table.verticalScrollBar().valueChanged.connect(self._load_more_when_scrolled)
        splitter.addWidget(self.table)
        self.detail = QTextBrowser()
        self.detail.setPlaceholderText("选择一行查看完整内容")
        self.detail.setMaximumHeight(280 if name in {"要素映射", "异常检测"} else 170)
        splitter.addWidget(self.detail)
        splitter.setSizes([500, 230] if name in {"要素映射", "异常检测"} else [560, 130])
        layout.addWidget(splitter, 1)

    def load_csv(self, path: Path) -> None:
        self.pending_csv_path = None
        self.rows, self.headers = [], []
        if path.exists():
            with path.open("r", encoding="utf-8-sig", newline="") as fh:
                reader = csv.DictReader(fh)
                self.headers = reader.fieldnames or []
                self.rows = list(reader)
        if self.name == "异常检测":
            self.kind_filter.blockSignals(True)
            self.kind_filter.clear()
            self.kind_filter.addItems(["全部类别"] + sorted({row.get("category", "") for row in self.rows} - {""}))
            self.kind_filter.blockSignals(False)
        self.apply_filter()

    def defer_csv(self, path: Path) -> None:
        """Clear stale results and postpone file I/O until this tab is opened."""
        self.pending_csv_path = path
        self.rows, self.headers, self.table_headers, self.proxy_rows = [], [], [], []
        self.loaded_count = 0
        self.model.clear()
        self.count_label.setText("等待打开此页后加载")
        self.load_more_button.setVisible(False)
        self.detail.clear()
        self.copy_button.setEnabled(False)

    def load_pending_csv(self) -> None:
        if self.pending_csv_path is not None:
            self.load_csv(self.pending_csv_path)

    def apply_filter(self) -> None:
        query = self.search.text().strip().lower()
        kind = self.kind_filter.currentText()
        selected: list[int] = []
        for index, row in enumerate(self.rows):
            if query and query not in " ".join(str(v).lower() for v in row.values()):
                continue
            if self.name == "进路分析" and kind != "全部判定" and row.get("route_kind") != kind:
                continue
            if self.name == "要素映射" and kind != "全部状态":
                status = row.get("mapping_status", "")
                if kind == "需核对":
                    if status in {"一致", "物理引用覆盖（有补充）", "未核验"}:
                        continue
                elif status != kind:
                    continue
            if self.name == "异常检测" and kind != "全部类别" and row.get("category") != kind:
                continue
            selected.append(index)
        self.proxy_rows = selected
        self.loaded_count = 0
        sorting = self.table.isSortingEnabled()
        self.table.setSortingEnabled(False)
        selection_model = self.table.selectionModel()
        selection_model.blockSignals(True)
        self.model.clear()
        self.table_headers = (
            [field for field in ROUTE_TABLE_FIELDS if field in self.headers]
            if self.name == "进路分析" else list(self.headers)
        )
        if self.name == "要素映射":
            self.table_headers = [field for field in (
                "element_type", "element_name", "mapping_status", "primary_count",
                "primary_digit_names", "primary_bit_positions", "mapping_note",
            ) if field in self.headers]
        elif self.name == "异常检测":
            self.table_headers = [field for field in self.headers
                                  if field not in {"object_code", "element_type", "station_code"}
                                  and any(row.get(field) for row in self.rows)]
        titles = dict(FIELD_TITLES)
        if self.name == "信号事件":
            titles.update(old_value="转换前值", new_value="转换后值",
                          old_state="转换前状态", new_state="转换后状态")
        self.model.setHorizontalHeaderLabels([
            titles.get(x, x) for x in self.table_headers
        ])
        self._append_rows(0, min(RESULT_TABLE_PAGE_SIZE, len(selected)))
        self.loaded_count = min(RESULT_TABLE_PAGE_SIZE, len(selected))
        self.table.setSortingEnabled(sorting)
        selection_model.blockSignals(False)
        self._update_loaded_state()
        self._adjust_columns()
        self.detail.clear()
        self.copy_button.setEnabled(False)

    def _append_rows(self, start: int, end: int) -> None:
        for source_index in self.proxy_rows[start:end]:
            row = self.rows[source_index]
            items: list[QStandardItem] = []
            for field in self.table_headers:
                value = row.get(field, "")
                if not value:
                    fallback_fields = {
                        "complete_signal_chain": "signal_chain",
                        "complete_route_full_open_time": "route_full_open_time",
                        "complete_end_signals": "end_signals",
                    }
                    fallback_field = fallback_fields.get(field)
                    if fallback_field:
                        value = row.get(fallback_field, "")
                item = QStandardItem(str(value))
                if field in {"detail", "mapping_note"}:
                    item.setText(str(value).splitlines()[0] if value else "")
                    item.setToolTip(str(value))
                if field == "element_type":
                    item.setText({"signal": "信号机", "switch": "道岔", "track": "轨道区段"}.get(value, value))
                elif field == "severity":
                    item.setText({"warning": "警告", "info": "提示", "error": "错误"}.get(value, value))
                item.setEditable(False)
                item.setData(source_index, Qt.ItemDataRole.UserRole)
                if field in {
                    "complete_signal_chain", "signal_chain", "track_circuits",
                    "complete_track_circuits", "occupied_sequence",
                }:
                    item.setToolTip(str(value))
                if field == "confidence":
                    color = {"高": "#087f5b", "中": "#b26a00", "低": "#b42318"}.get(row.get(field, ""))
                    if color:
                        item.setForeground(QColor(color))
                        item.setFont(QFont(item.font().family(), item.font().pointSize(), QFont.Weight.Bold))
                if field == "route_kind":
                    color = {"实际走行进路": "#087f5b", "候选进路": "#b26a00", "未解析": "#b42318"}.get(row.get(field, ""))
                    if color:
                        item.setForeground(QColor(color))
                if field == "mapping_status":
                    item.setForeground(QColor({"一致": "#087f5b", "物理引用覆盖（有补充）": "#168aad", "未核验": "#64748b"}.get(value, "#b26a00")))
                if ((self.name == "异常检测" and field == "object_name")
                        or (self.name == "要素映射" and field == "element_name")) and value:
                    item.setForeground(QColor("#087f80"))
                    link_font = item.font()
                    link_font.setUnderline(True)
                    item.setFont(link_font)
                    item.setToolTip("点击后在站场平面图中定位此设备")
                items.append(item)
            self.model.appendRow(items)

    def _update_loaded_state(self) -> None:
        total = len(self.proxy_rows)
        self.count_label.setText(f"{total:,} 条（已加载 {self.loaded_count:,} 条）")
        remaining = total - self.loaded_count
        self.load_more_button.setVisible(remaining > 0)
        self.load_more_button.setText(f"加载更多（剩余 {remaining:,} 条）")

    def load_more(self) -> None:
        if self.loaded_count >= len(self.proxy_rows):
            return
        sorting = self.table.isSortingEnabled()
        self.table.setSortingEnabled(False)
        end = min(self.loaded_count + RESULT_TABLE_PAGE_SIZE, len(self.proxy_rows))
        self._append_rows(self.loaded_count, end)
        self.loaded_count = end
        self.table.setSortingEnabled(sorting)
        self._update_loaded_state()

    def _load_more_when_scrolled(self, value: int) -> None:
        scrollbar = self.table.verticalScrollBar()
        if value >= scrollbar.maximum() and self.loaded_count < len(self.proxy_rows):
            QTimer.singleShot(0, self.load_more)

    def _adjust_columns(self) -> None:
        header = self.table.horizontalHeader()
        for col, field in enumerate(self.table_headers):
            if self.name == "异常检测" and field == "point":
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.Interactive)
                self.table.setColumnWidth(col, 170)
            elif self.name == "要素映射" and field in {"primary_digit_names", "primary_bit_positions", "mapping_note"}:
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.Interactive)
                self.table.setColumnWidth(col, 280 if field != "primary_bit_positions" else 190)
            elif field == "complete_signal_chain":
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.Interactive)
                self.table.setColumnWidth(col, 280)
            elif field == "occupied_sequence":
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.Interactive)
                self.table.setColumnWidth(col, 230)
            elif field in {
                "notes", "detail", "track_circuits", "required_switches",
                "primary_digit_names", "primary_bit_positions", "condll_names",
                "condll_logic_names", "mapping_note",
            }:
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.Stretch)
            else:
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.ResizeToContents)

    def show_detail(self) -> None:
        indexes = self.table.selectionModel().selectedRows()
        if not indexes:
            self.detail.clear()
            self.copy_button.setEnabled(False)
            return
        row = _resolve_row(self.rows, self.model, indexes[0].row())
        if row is None:
            self.detail.clear()
            self.copy_button.setEnabled(False)
            return
        self.copy_button.setEnabled(True)
        self.rowSelected.emit(row)
        parts = []
        detail_fields = list(self.headers)
        if self.name in {"要素映射", "异常检测"}:
            first_fields = (["mapping_status", "mapping_note", "condll_references",
                             "primary_digit_names", "primary_bit_positions", "primary_digit_addresses"]
                            if self.name == "要素映射" else ["detail", "category", "object_name", "point"])
            detail_fields = [field for field in first_fields if field in self.headers] + [
                field for field in self.headers if field not in first_fields]
        for field in detail_fields:
            value = row.get(field, "")
            if value:
                parts.append(
                    f"<tr><td style='color:#64748b;padding:4px 12px 4px 0;white-space:nowrap'>"
                    f"{html.escape(FIELD_TITLES.get(field, field))}</td>"
                    f"<td style='padding:4px 0'>{html.escape(str(value)).replace(chr(10), '<br>')}</td></tr>"
                )
        self.detail.setHtml("<table cellspacing='0'>" + "".join(parts) + "</table>")

    def copy_current_row(self) -> None:
        indexes = self.table.selectionModel().selectedRows()
        if not indexes:
            return
        row = _resolve_row(self.rows, self.model, indexes[0].row())
        if row is None:
            return
        text = json.dumps(row, ensure_ascii=False, indent=2)
        QApplication.clipboard().setText(text)
        self.copy_button.setText("已复制")
        QTimer.singleShot(1500, lambda: self.copy_button.setText("复制整条记录"))

    def _activate_current(self) -> None:
        indexes = self.table.selectionModel().selectedRows()
        if not indexes:
            return
        row = _resolve_row(self.rows, self.model, indexes[0].row())
        if row is None:
            return
        self.rowActivated.emit(row)

    def _activate_device_cell(self, index: Any) -> None:
        if (
            self.name not in {"异常检测", "要素映射"}
            or not index.isValid()
            or index.column() >= len(self.table_headers)
            or self.table_headers[index.column()] != ("element_name" if self.name == "要素映射" else "object_name")
        ):
            return
        row = _resolve_row(self.rows, self.model, index.row())
        if row is not None and str(row.get("element_name", row.get("object_name", ""))).strip():
            self.deviceActivated.emit(row)

    def select_route(self, route_id: str) -> bool:
        self.search.clear()
        if self.name == "进路分析":
            self.kind_filter.setCurrentIndex(0)
        route_position = next(
            (position for position, source_index in enumerate(self.proxy_rows)
             if self.rows[source_index].get("route_id") == route_id),
            None,
        )
        if route_position is not None:
            while self.loaded_count <= route_position:
                self.load_more()
        for row_index in range(self.model.rowCount()):
            row = _resolve_row(self.rows, self.model, row_index)
            if row and row.get("route_id") == route_id:
                self.table.selectRow(row_index)
                index = self.model.index(row_index, 0)
                self.table.scrollTo(index, QTableView.ScrollHint.PositionAtCenter)
                return True
        return False


class ElementSearchPanel(QWidget):
    routeActivated = Signal(str)

    def __init__(self, parent: QWidget | None = None):
        super().__init__(parent)
        self.rows: list[dict[str, str]] = []
        self.pending_csv_path: Path | None = None
        self.proxy_rows: list[int] = []
        self.loaded_count = 0
        self.headers = ["route_id", "open_time", "element_type", "element_name", "element_code",
                        "role", "required_state", "evidence_time", "route_kind", "confidence"]
        self.model = QStandardItemModel(self)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 8, 0, 0)
        layout.setSpacing(8)

        toolbar = QHBoxLayout()
        self.type_filter = QComboBox()
        self.type_filter.addItems(["全部类型", "信号机", "道岔", "轨道电路", "绝缘节"])
        self.role_filter = QComboBox()
        self.role_filter.addItems(["全部角色", "始端信号", "终端信号", "进路路径", "道岔条件", "占用证据"])
        self.keyword = QLineEdit()
        self.keyword.setPlaceholderText("输入要素名称或唯一编码，如 D20、12DG、0923483080300036…")
        self.keyword.setClearButtonEnabled(True)
        self.count_label = QLabel("0 条")
        self.count_label.setObjectName("muted")
        toolbar.addWidget(self.type_filter)
        toolbar.addWidget(self.role_filter)
        toolbar.addWidget(self.keyword, 1)
        toolbar.addWidget(self.count_label)
        layout.addLayout(toolbar)

        tip = QLabel("双击记录可跳转到对应进路并在平面图上定位。相同要素可按不同角色多次出现。")
        tip.setObjectName("sectionHint")
        layout.addWidget(tip)
        self.table = QTableView()
        self.table.setModel(self.model)
        self.table.setAlternatingRowColors(True)
        self.table.setSelectionBehavior(QTableView.SelectionBehavior.SelectRows)
        self.table.setSelectionMode(QTableView.SelectionMode.SingleSelection)
        self.table.setSortingEnabled(True)
        self.table.verticalHeader().setVisible(False)
        self.table.horizontalHeader().setStretchLastSection(True)
        self.table.doubleClicked.connect(self._activate)
        layout.addWidget(self.table, 1)
        self.load_more_button = QPushButton("加载更多")
        self.load_more_button.setVisible(False)
        self.load_more_button.clicked.connect(self.load_more)
        layout.addWidget(self.load_more_button)
        self.keyword.textChanged.connect(self.apply_filter)
        self.type_filter.currentTextChanged.connect(self.apply_filter)
        self.role_filter.currentTextChanged.connect(self.apply_filter)

    def defer_csv(self, path: Path) -> None:
        self.pending_csv_path = path
        self.rows, self.proxy_rows = [], []
        self.loaded_count = 0
        self.model.clear()
        self.count_label.setText("等待打开此页后加载")
        self.load_more_button.setVisible(False)

    def load_pending_csv(self) -> None:
        if self.pending_csv_path is not None:
            self.load_csv(self.pending_csv_path)

    def load_csv(self, path: Path) -> None:
        self.pending_csv_path = None
        self.rows = []
        if path.exists():
            with path.open("r", encoding="utf-8-sig", newline="") as fh:
                self.rows = list(csv.DictReader(fh))
        self.apply_filter()

    def apply_filter(self) -> None:
        query = self.keyword.text().strip().lower()
        feature_type = self.type_filter.currentText()
        role = self.role_filter.currentText()
        selected = []
        for index, row in enumerate(self.rows):
            if feature_type != "全部类型" and row.get("element_type") != feature_type:
                continue
            if role != "全部角色" and row.get("role") != role:
                continue
            if query and query not in f"{row.get('element_name','')} {row.get('element_code','')}".lower():
                continue
            selected.append(index)
        sorting = self.table.isSortingEnabled()
        self.table.setSortingEnabled(False)
        self.model.clear()
        self.model.setHorizontalHeaderLabels([FIELD_TITLES.get(x, x) for x in self.headers])
        self.proxy_rows = selected
        self.loaded_count = min(RESULT_TABLE_PAGE_SIZE, len(selected))
        self._append_rows(0, self.loaded_count)
        self.table.setSortingEnabled(sorting)
        self._update_loaded_state()
        header = self.table.horizontalHeader()
        for col, field in enumerate(self.headers):
            header.setSectionResizeMode(
                col, QHeaderView.ResizeMode.Stretch if field in {"route_id", "element_code"}
                else QHeaderView.ResizeMode.ResizeToContents
            )

    def _append_rows(self, start: int, end: int) -> None:
        for source_index in self.proxy_rows[start:end]:
            row = self.rows[source_index]
            items = []
            for field in self.headers:
                item = QStandardItem(str(row.get(field, "")))
                item.setEditable(False)
                item.setData(source_index, Qt.ItemDataRole.UserRole)
                if field == "role" and row.get(field) == "占用证据":
                    item.setForeground(QColor("#087f5b"))
                items.append(item)
            self.model.appendRow(items)

    def _update_loaded_state(self) -> None:
        remaining = len(self.proxy_rows) - self.loaded_count
        self.count_label.setText(f"{len(self.proxy_rows):,} 条，已载入 {self.loaded_count:,} 条")
        self.load_more_button.setVisible(remaining > 0)
        self.load_more_button.setText(f"加载更多（剩余 {remaining:,} 条）")

    def load_more(self) -> None:
        end = min(self.loaded_count + RESULT_TABLE_PAGE_SIZE, len(self.proxy_rows))
        sorting = self.table.isSortingEnabled()
        self.table.setSortingEnabled(False)
        self._append_rows(self.loaded_count, end)
        self.loaded_count = end
        self.table.setSortingEnabled(sorting)
        self._update_loaded_state()

    def search_feature(self, feature_type: str, code: str, name: str = "") -> None:
        self.load_pending_csv()
        index = self.type_filter.findText(feature_type)
        self.type_filter.setCurrentIndex(index if index >= 0 else 0)
        self.keyword.setText(code or name)
        self.apply_filter()

    def _activate(self) -> None:
        indexes = self.table.selectionModel().selectedRows()
        if not indexes:
            return
        row = _resolve_row(self.rows, self.model, indexes[0].row())
        route_id = row.get("route_id", "") if row else ""
        if route_id:
            self.routeActivated.emit(route_id)


class AnalysisWorker(QThread):
    succeeded = Signal(dict, str, object)
    failed = Signal(str, str)
    stage = Signal(str)

    def __init__(self, args: Namespace, output_dir: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.args = args
        self.output_dir = output_dir

    def run(self) -> None:
        try:
            stage_text = (
                "正在根据历史信号键值建立站场拓扑…"
                if getattr(self.args, "signal_api_url", "")
                else "正在解码原始互通报文并映射站场…"
                if getattr(self.args, "raw_signal_config", "")
                else "正在读取码位表并建立站场拓扑…"
            )
            self.stage.emit(stage_text)
            summary = analyze(self.args)
            self.stage.emit("正在载入分析结果…")
            prepared = {}
            root = Path(self.output_dir)
            station_codes = list(summary.get("stations", {}))
            station_prefix = summary.get("station_prefix") or (station_codes[0][:7] if station_codes else "")
            map_file = getattr(self.args, "map", "") or summary.get("map", "")
            if station_prefix and map_file:
                try:
                    self.stage.emit("正在后台载入回放状态快照…")
                    _, features = load_station_features(map_file, station_prefix)
                    feature_by_code = {
                        f.code: f for name, group in features.items() if name != "标签" for f in group
                    }
                    prepared["frame_state_maps"] = prepare_frame_state_maps(
                        root / "frame_state_maps.csv", feature_by_code
                    )
                except Exception as exc:
                    prepared["map_error"] = str(exc)
            self.succeeded.emit(summary, self.output_dir, prepared)
        except Exception as exc:  # 后台线程必须将详细错误带回主线程
            self.failed.emit(str(exc), traceback.format_exc())


class StationLookupWorker(QThread):
    """在线获取站场清单；网络请求放在后台，避免界面卡顿。"""

    succeeded = Signal(object, str)
    failed = Signal(str)

    def __init__(self, keyword: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.keyword = keyword.casefold()

    def run(self) -> None:
        try:
            if self.isInterruptionRequested():
                return
            query = urlencode({
                "t": int(time.time() * 1000),
                "bureauCode": "",
            })
            with urlopen(f"{STATION_LOOKUP_API}?{query}", timeout=12) as response:
                payload = json.loads(response.read().decode("utf-8"))
            if self.isInterruptionRequested():
                return
            if not payload.get("success"):
                raise ValueError(payload.get("errmsg") or "站场查询接口返回失败")

            stations: list[dict[str, str]] = []
            seen: set[str] = set()
            for item in payload.get("data") or []:
                code = str(item.get("code") or "").strip()
                name = str(item.get("name") or "").strip()
                if item.get("category") != "STATION" or len(code) < 7 or not code[:7].isdigit():
                    continue
                if self.keyword and self.keyword not in name.casefold() and self.keyword not in code:
                    continue
                station_code = code[:7]
                if station_code in seen:
                    continue
                seen.add(station_code)
                stations.append({"code": code, "station_code": station_code, "name": name})
            stations.sort(key=lambda item: (item["name"], item["code"]))
            self.succeeded.emit(stations[:300], "查询结果过多，仅显示前 300 条" if len(stations) > 300 else "")
        except Exception as exc:
            self.failed.emit(str(exc))


class PathRow(QWidget):
    def __init__(self, placeholder: str, mode: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.mode = mode
        # 保留一个合理的单行宽度；侧栏变窄时 QFormLayout 会自动换行。
        self.setMinimumWidth(180)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(6)
        self.edit = QLineEdit()
        # 长路径占位文本不应成为布局的硬性最小宽度，否则窄侧栏会裁掉输入框。
        self.edit.setMinimumWidth(0)
        self.edit.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Fixed)
        self.edit.setPlaceholderText(placeholder)
        self.edit.setClearButtonEnabled(True)
        layout.addWidget(self.edit, 1)
        self.button = QToolButton()
        self.button.setIcon(self.style().standardIcon(
            QStyle.StandardPixmap.SP_DirOpenIcon if mode == "dir" else QStyle.StandardPixmap.SP_FileIcon
        ))
        self.button.setToolTip("浏览")
        self.button.clicked.connect(self.browse)
        layout.addWidget(self.button)

    def browse(self) -> None:
        current = self.edit.text().strip()
        start = current if current else str(Path.home())
        if self.mode in {"dir", "map_dir"}:
            title = "选择地图文件夹" if self.mode == "map_dir" else "选择输出目录"
            value = QFileDialog.getExistingDirectory(self, title, start)
        elif self.mode == "log":
            first = current.split(";", 1)[0].strip()
            start = first if first else start
            values, _ = QFileDialog.getOpenFileNames(
                self, "选择一份或多份信号/TDCS日志", start,
                "日志文件 (*.log *.txt);;所有文件 (*)"
            )
            value = "; ".join(values)
        else:
            value, _ = QFileDialog.getOpenFileName(
                self, "选择码位缓存或 Digit INI", start,
                "配置文件 (*.json *.ini);;JSON (*.json);;INI (*.ini);;所有文件 (*)",
            )
        if value:
            self.edit.setText(value)
            self.edit.setToolTip(value.replace("; ", "\n"))


class MainWindow(QMainWindow):
    def __init__(self):
        super().__init__()
        self.settings = QSettings(ORG_NAME, "SignalRouteAnalyzer")
        self.worker: AnalysisWorker | None = None
        self.station_lookup_worker: StationLookupWorker | None = None
        self._station_lookup_query = ""
        self._station_lookup_closing = False
        self._station_lookup_pending = False
        self.current_output = ""
        self.current_map_file = ""
        self.results_fullscreen = False
        self._results_previous_window_state = Qt.WindowState.WindowNoState
        self._results_previous_splitter_sizes: list[int] = []
        self._results_previous_geometry: Any = None
        self.setWindowTitle(APP_TITLE)
        self.setMinimumSize(1120, 720)
        self.resize(1460, 900)
        self.setStyleSheet(APP_STYLE)
        self._build_ui()
        self.map_path.edit.textChanged.connect(self._raw_config_changed)
        self._restore_settings()

    def _build_ui(self) -> None:
        root = QWidget()
        root.setObjectName("root")
        self.setCentralWidget(root)
        root_layout = QVBoxLayout(root)
        root_layout.setContentsMargins(0, 0, 0, 0)
        root_layout.setSpacing(0)
        self.root_layout = root_layout

        top = QFrame()
        top.setObjectName("topBar")
        top.setFixedHeight(76)
        top_layout = QHBoxLayout(top)
        top_layout.setContentsMargins(24, 10, 24, 10)
        mark = QLabel("路")
        mark.setObjectName("brandMark")
        mark.setAlignment(Qt.AlignmentFlag.AlignCenter)
        mark.setFixedSize(44, 44)
        top_layout.addWidget(mark)
        title_box = QVBoxLayout()
        title_box.setSpacing(1)
        title = QLabel(APP_TITLE)
        title.setObjectName("appTitle")
        subtitle = QLabel("日志状态检测 · 站场拓扑求解 · 轨道占用验证")
        subtitle.setObjectName("appSubtitle")
        title_box.addWidget(title)
        title_box.addWidget(subtitle)
        top_layout.addLayout(title_box)
        top_layout.addStretch()
        self.status_pill = QLabel("等待配置")
        self.status_pill.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.status_pill.setStyleSheet(
            "color:#dceaf5;background:#183b5c;border:1px solid #315875;border-radius:14px;padding:5px 13px;"
        )
        top_layout.addWidget(self.status_pill)
        root_layout.addWidget(top)
        self.top_bar = top

        body = QSplitter(Qt.Orientation.Horizontal)
        body.setObjectName("mainSplitter")
        body.setContentsMargins(16, 16, 16, 16)
        body.setHandleWidth(8)
        root_layout.addWidget(body, 1)
        side_panel = self._build_side_panel()
        content = self._build_content()
        body.addWidget(side_panel)
        body.addWidget(content)
        body.setCollapsible(0, True)
        body.setCollapsible(1, False)
        body.setStretchFactor(0, 0)
        body.setStretchFactor(1, 1)
        body.setSizes([430, 1030])
        self.main_splitter = body
        self.side_panel = side_panel
        body.splitterMoved.connect(self._restore_side_panel_on_drag)

    def _build_side_panel(self) -> QWidget:
        outer = QFrame()
        outer.setObjectName("sidePanel")
        # 展开状态固定宽度，避免回放详情栏显示/隐藏时外层 splitter 重新分配
        # 空间并缩放配置栏；仍可通过“收起”按钮完全隐藏。
        outer.setFixedWidth(SIDE_PANEL_WIDTH)
        outer_layout = QVBoxLayout(outer)
        outer_layout.setContentsMargins(0, 0, 0, 0)
        scroll = QScrollArea()
        scroll.setWidgetResizable(True)
        scroll.setFrameShape(QFrame.Shape.NoFrame)
        scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        panel = QWidget()
        # 不要让长占位文本把滚动内容撑出视口；窄侧栏应通过换行适配。
        panel.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Preferred)
        layout = QVBoxLayout(panel)
        layout.setContentsMargins(18, 18, 18, 18)
        layout.setSpacing(10)

        title_row = QHBoxLayout()
        title = QLabel("分析配置")
        title.setObjectName("sectionTitle")
        title_row.addWidget(title)
        title_row.addStretch()
        self.side_toggle_button = QToolButton()
        self.side_toggle_button.setText("收起")
        self.side_toggle_button.setToolTip("收起分析配置栏")
        self.side_toggle_button.clicked.connect(self._toggle_side_panel)
        title_row.addWidget(self.side_toggle_button)
        layout.addLayout(title_row)
        source_group = QGroupBox("信号来源（单选）")
        source_layout = QVBoxLayout(source_group)
        source_layout.setSpacing(8)
        self.signal_source_group = QButtonGroup(self)
        self.signal_source_group.setExclusive(True)
        self.signal_source_buttons = {}
        for key, (label, capability) in SIGNAL_SOURCE_OPTIONS.items():
            if key in ("tdcs", "whole_pack_hex", "record"):
                continue
            button = QRadioButton(label)
            button.setToolTip(capability)
            self.signal_source_group.addButton(button)
            self.signal_source_buttons[key] = button
            source_layout.addWidget(button)
        self.signal_source_buttons["signal_api"].setChecked(True)
        self.log_format = QComboBox()
        for label, key in (("自动识别日志格式", "auto"), ("TDCS 状态日志", "tdcs"),
                           ("互通完整报文", "whole_pack_hex"), ("Record 全量日志", "record")):
            self.log_format.addItem(label, key)
        source_layout.addWidget(self.log_format)
        self.source_capability = QLabel()
        self.source_capability.setWordWrap(True)
        self.source_capability.setStyleSheet(
            "color:#244e65;background:#edf7f7;border-radius:6px;padding:8px;font-weight:400;"
        )
        source_layout.addWidget(self.source_capability)
        layout.addWidget(source_group)

        form = QFormLayout()
        form.setFieldGrowthPolicy(QFormLayout.FieldGrowthPolicy.AllNonFixedFieldsGrow)
        form.setRowWrapPolicy(QFormLayout.RowWrapPolicy.WrapLongRows)
        form.setLabelAlignment(Qt.AlignmentFlag.AlignLeft)
        form.setVerticalSpacing(9)
        self.log_path = PathRow("选择当前来源的日志", "log")
        self.map_path = PathRow("包含 <7位站码>.map 的文件夹", "map_dir")
        self.output_path = PathRow("结果输出目录", "dir")
        self.station_code = QLineEdit()
        self.station_code.setPlaceholderText("如 0923483")
        self.station_code.setMaxLength(7)
        self.station_keyword = QComboBox()
        self.station_keyword.setEditable(True)
        self.station_keyword.setInsertPolicy(QComboBox.InsertPolicy.NoInsert)
        self.station_keyword.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.station_keyword.setMinimumContentsLength(18)
        self.station_keyword.lineEdit().setPlaceholderText("输入名称/编码自动搜索")
        self.station_keyword.completer().setCompletionMode(QCompleter.CompletionMode.UnfilteredPopupCompletion)
        self.station_lookup_timer = QTimer(self)
        self.station_lookup_timer.setSingleShot(True)
        self.station_lookup_timer.setInterval(300)
        self.station_lookup_timer.timeout.connect(self.lookup_station)
        self.station_keyword.lineEdit().textEdited.connect(self._queue_station_lookup)
        self.station_keyword.lineEdit().returnPressed.connect(self.lookup_station)
        self.station_keyword.activated.connect(self._apply_station_lookup)
        self.log_path_label = QLabel("日志文件（可多选）")
        form.addRow(self.log_path_label, self.log_path)
        form.addRow("地图文件夹", self.map_path)
        form.addRow("站场名称/编码", self.station_keyword)
        form.addRow("7位站码", self.station_code)
        form.addRow("输出目录", self.output_path)
        layout.addLayout(form)

        self.station_filter_check = QCheckBox("分析前按 7 位站码预筛日志（推荐，更快）")
        self.station_filter_check.setChecked(True)
        self.station_filter_check.setToolTip("筛选结果保存到输出目录的 .station_filtered_logs，不影响原始日志")
        layout.addWidget(self.station_filter_check)

        self.offline_check = QCheckBox("使用离线码位缓存（不连接数据库）")
        self.offline_check.toggled.connect(self._toggle_source)
        layout.addWidget(self.offline_check)
        self.cache_path = PathRow("code_map_cache.json", "json")
        layout.addWidget(self.cache_path)

        self.raw_signal_full_only_check = QCheckBox("仅全量信号回放")
        self.raw_signal_full_only_check.setToolTip("仅使用全量包更新信号、道岔和区段；两次全量之间保持上次状态。需重新分析生效。")
        layout.addWidget(self.raw_signal_full_only_check)
        self.raw_signal_config_path = PathRow("原始信号配置 JSON（含 codeMapData）或 Digit INI", "json")
        self.raw_signal_config_path.edit.textChanged.connect(self._raw_config_changed)
        layout.addWidget(self.raw_signal_config_path)

        self.signal_api_group = QGroupBox("信号回放接口")
        api_form = QFormLayout(self.signal_api_group)
        api_form.setRowWrapPolicy(QFormLayout.RowWrapPolicy.WrapLongRows)
        api_form.setLabelAlignment(Qt.AlignmentFlag.AlignLeft | Qt.AlignmentFlag.AlignVCenter)
        self.signal_api_endpoint = NoWheelComboBox()
        self.signal_api_endpoints = load_history_signal_endpoints()
        for option in self.signal_api_endpoints:
            self.signal_api_endpoint.addItem(option["name"], option)
        self.signal_api_endpoint.currentIndexChanged.connect(self._apply_signal_endpoint)
        self.signal_api_time = CurrentDateTimeEdit(QDateTime.currentDateTime())
        self.signal_api_time.setDisplayFormat("yyyy-MM-dd HH:mm:ss")
        self.signal_api_time.setCalendarPopup(True)
        self.signal_api_time.setButtonSymbols(QAbstractSpinBox.ButtonSymbols.NoButtons)
        self.signal_api_range_minutes = NoWheelSpinBox()
        self.signal_api_range_minutes.setRange(1, 7 * 24 * 60)
        self.signal_api_range_minutes.setValue(30)
        # Hide subcontrols explicitly: Qt's styled NoButtons layout can collapse the editor.
        self.signal_api_range_minutes.setStyleSheet(
            "QSpinBox::up-button, QSpinBox::down-button {width: 0; height: 0; border: none;}"
        )
        self.signal_api_range_minutes.setToolTip("时间范围（分钟）：在所选时间前后各取此分钟数")
        self.signal_api_range_minutes.lineEdit().setPlaceholderText("时间范围（分钟）")
        for field in (self.signal_api_time, self.signal_api_range_minutes):
            field.setAlignment(Qt.AlignmentFlag.AlignLeft | Qt.AlignmentFlag.AlignVCenter)
            # The outer spin box supplies padding; avoid padding its nested editor twice.
            field.lineEdit().setStyleSheet("padding: 0; border: none; background: transparent;")
        self.signal_api_range_minutes.lineEdit().setStyleSheet(
            "padding: 0 10px; border: none; background: transparent;"
        )
        self.signal_api_user = QLineEdit()
        self.signal_api_user.setPlaceholderText("接口需要登录时填写")
        self.signal_api_password = QLineEdit()
        self.signal_api_password.setEchoMode(QLineEdit.EchoMode.Password)
        self.signal_api_password.setPlaceholderText("接口需要登录时填写")
        for field in (self.signal_api_endpoint, self.signal_api_time,
                      self.signal_api_range_minutes, self.signal_api_user,
                      self.signal_api_password):
            field.setMinimumWidth(140)
            field.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Fixed)
        api_form.addRow("局点", self.signal_api_endpoint)
        api_form.addRow("开始时间", self.signal_api_time)
        api_form.addRow("时间范围", self.signal_api_range_minutes)
        api_form.addRow("接口用户", self.signal_api_user)
        api_form.addRow("接口密码", self.signal_api_password)
        layout.addWidget(self.signal_api_group)
        self._apply_signal_endpoint(0)

        self.db_group = QGroupBox("数据库连接")
        db_form = QFormLayout(self.db_group)
        db_form.setRowWrapPolicy(QFormLayout.RowWrapPolicy.WrapLongRows)
        db_form.setVerticalSpacing(8)
        self.pg_host = QLineEdit("10.0.1.187")
        self.pg_port = QLineEdit("5432")
        self.pg_db = QLineEdit("teee_signal_dc")
        self.pg_user = QLineEdit("postgres")
        self.pg_password = QLineEdit()
        self.pg_password.setEchoMode(QLineEdit.EchoMode.Password)
        self.pg_password.setPlaceholderText("仅本次运行使用，不保存")
        for field in (self.pg_host, self.pg_port, self.pg_db, self.pg_user, self.pg_password):
            field.setMinimumWidth(140)
            field.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Fixed)
        db_form.addRow("主机", self.pg_host)
        db_form.addRow("端口", self.pg_port)
        db_form.addRow("数据库", self.pg_db)
        db_form.addRow("用户", self.pg_user)
        db_form.addRow("密码", self.pg_password)
        layout.addWidget(self.db_group)

        self.advanced = QGroupBox("高级参数")
        self.advanced.setCheckable(True)
        self.advanced.setChecked(False)
        advanced_layout = QVBoxLayout(self.advanced)
        self.advanced_content = QWidget()
        advanced_layout.addWidget(self.advanced_content)
        advanced_form = QFormLayout(self.advanced_content)
        advanced_form.setContentsMargins(0, 0, 0, 0)
        self.advanced.toggled.connect(self.advanced_content.setVisible)
        self.advanced_content.setVisible(False)
        advanced_form.setRowWrapPolicy(QFormLayout.RowWrapPolicy.WrapLongRows)
        self.route_window = QLineEdit("300")
        self.max_depth = QLineEdit("128")
        self.signal_timeout = QLineEdit("300")
        self.switch_timeout = QLineEdit("10")
        self.track_timeout = QLineEdit("600")
        self.map_text_size = QLineEdit("8")
        self.map_text_visibility_zoom = QLineEdit("1500")
        for field in (
            self.route_window, self.max_depth, self.signal_timeout,
            self.switch_timeout, self.track_timeout, self.map_text_size,
            self.map_text_visibility_zoom,
        ):
            field.setMinimumWidth(130)
            field.setSizePolicy(QSizePolicy.Policy.Ignored, QSizePolicy.Policy.Fixed)
        self.map_text_size.editingFinished.connect(self._apply_map_text_options)
        self.map_text_visibility_zoom.editingFinished.connect(self._apply_map_text_options)
        advanced_form.addRow("占用匹配窗口/秒", self.route_window)
        advanced_form.addRow("拓扑最大深度", self.max_depth)
        advanced_form.addRow("信号开放超时/秒", self.signal_timeout)
        advanced_form.addRow("道岔转换超时/秒", self.switch_timeout)
        advanced_form.addRow("轨道占用超时/秒", self.track_timeout)
        advanced_form.addRow("平面图文字基准字号/磅", self.map_text_size)
        advanced_form.addRow("文字显隐缩放阈值/%", self.map_text_visibility_zoom)
        layout.addWidget(self.advanced)
        layout.addStretch()
        scroll.setWidget(panel)
        outer_layout.addWidget(scroll, 1)

        footer = QFrame()
        footer.setStyleSheet("QFrame{border-top:1px solid #dfe7ef;background:#ffffff;}")
        footer_layout = QVBoxLayout(footer)
        footer_layout.setContentsMargins(18, 12, 18, 15)
        footer_layout.setSpacing(7)
        self.run_button = QPushButton("开始分析")
        self.run_button.setObjectName("primaryButton")
        self.run_button.setIcon(self.style().standardIcon(QStyle.StandardPixmap.SP_MediaPlay))
        self.run_button.clicked.connect(self.start_analysis)
        footer_layout.addWidget(self.run_button)
        self.progress = QProgressBar()
        self.progress.setTextVisible(False)
        self.progress.setRange(0, 1)
        self.progress.setValue(0)
        footer_layout.addWidget(self.progress)
        self.stage_label = QLabel("准备就绪")
        self.stage_label.setObjectName("muted")
        self.stage_label.setWordWrap(True)
        footer_layout.addWidget(self.stage_label)
        outer_layout.addWidget(footer)
        self.signal_source_group.buttonToggled.connect(
            lambda _button, checked: self._signal_source_changed() if checked else None
        )
        self.log_format.currentIndexChanged.connect(lambda _: self._signal_source_changed())
        self.log_path.edit.textChanged.connect(lambda _: self._signal_source_changed())
        self._signal_source_changed()
        return outer

    def _build_content(self) -> QWidget:
        content = QWidget()
        layout = QVBoxLayout(content)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(12)
        metrics_panel = QWidget()
        metric_layout = QGridLayout(metrics_panel)
        metric_layout.setContentsMargins(0, 0, 0, 0)
        metric_layout.setSpacing(10)
        self.metric_frames = MetricCard("有效日志帧", "#168aad")
        self.metric_routes = MetricCard("信号开放进路", "#13a6a6")
        self.metric_actual = MetricCard("有轨道占用证据", "#2b9348")
        self.metric_anomalies = MetricCard("检测异常", "#e07a5f")
        for col, card in enumerate((self.metric_frames, self.metric_routes, self.metric_actual, self.metric_anomalies)):
            metric_layout.addWidget(card, 0, col)
            metric_layout.setColumnStretch(col, 1)
        layout.addWidget(metrics_panel)
        self.metrics_panel = metrics_panel

        card = QFrame()
        card.setObjectName("contentCard")
        card_layout = QVBoxLayout(card)
        card_layout.setContentsMargins(16, 12, 16, 14)
        header = QHBoxLayout()
        title = QLabel("分析结果")
        title.setObjectName("sectionTitle")
        header.addWidget(title)
        header.addStretch()
        self.fullscreen_button = QPushButton("全屏展示")
        self.fullscreen_button.setIcon(
            self.style().standardIcon(QStyle.StandardPixmap.SP_TitleBarMaxButton)
        )
        self.fullscreen_button.setToolTip("全屏显示分析结果（Esc 退出）")
        self.fullscreen_button.clicked.connect(self._toggle_results_fullscreen)
        header.addWidget(self.fullscreen_button)
        self.open_button = QPushButton("打开输出目录")
        self.open_button.setIcon(self.style().standardIcon(QStyle.StandardPixmap.SP_DirOpenIcon))
        self.open_button.setEnabled(False)
        self.open_button.clicked.connect(self.open_output)
        header.addWidget(self.open_button)
        card_layout.addLayout(header)

        self.tabs = QTabWidget()
        self.result_tables: dict[str, ResultTable] = {}
        route_table = ResultTable("进路分析")
        self.result_tables["进路分析"] = route_table
        self.route_tab_index = self.tabs.addTab(route_table, "进路分析")
        self.result_tab_indices: dict[int, ResultTable] = {self.route_tab_index: route_table}
        self.route_map = RouteMapPanel()
        self.map_tab_index = self.tabs.addTab(self.route_map, "站场平面图")
        self.element_search = ElementSearchPanel()
        self.element_tab_index = self.tabs.addTab(self.element_search, "要素反查")
        for name in TABLE_FILES:
            if name == "进路分析":
                continue
            table = ResultTable(name)
            self.result_tables[name] = table
            self.result_tab_indices[self.tabs.addTab(table, name)] = table
        route_table.rowSelected.connect(self.route_map.highlight_route)
        route_table.rowActivated.connect(self._show_route_map)
        self.element_search.routeActivated.connect(self._activate_route)
        self.result_tables["异常检测"].deviceActivated.connect(self._show_anomaly_device)
        self.result_tables["要素映射"].deviceActivated.connect(self._show_anomaly_device)
        self.full_signal_table = FullSignalTable()
        self.result_tab_indices[self.tabs.addTab(self.full_signal_table, "全量信号状态")] = self.full_signal_table
        self.tabs.currentChanged.connect(self._tab_changed)
        self.log_view = QTextBrowser()
        self.log_view.setPlaceholderText("运行信息将在这里显示")
        self.tabs.addTab(self.log_view, "运行记录")
        card_layout.addWidget(self.tabs, 1)
        layout.addWidget(card, 1)
        self.result_card = card
        return content

    def _show_route_map(self, row: dict[str, str]) -> None:
        self.tabs.setCurrentIndex(self.map_tab_index)
        self.route_map.highlight_route(row)

    def _activate_route(self, route_id: str) -> None:
        route_table = self.result_tables["进路分析"]
        if route_table.select_route(route_id):
            self.tabs.setCurrentIndex(self.map_tab_index)

    def _show_anomaly_device(self, row: dict[str, str]) -> None:
        category = str(row.get("category", ""))
        feature_type = {"signal": "信号机", "switch": "道岔", "track": "轨道电路"}.get(row.get("element_type")) or (
            "信号机" if "信号" in category
            else "道岔" if "道岔" in category
            else "轨道电路" if "轨道" in category
            else ""
        )
        code = str(row.get("element_code", row.get("object_code", "")))
        name = str(row.get("element_name", row.get("object_name", "")))
        station_code = str(row.get("station_code", ""))
        # 先显示地图页，让图形视口完成布局；随后定位才能使用正确的可视尺寸。
        self.tabs.setCurrentIndex(self.map_tab_index)
        QTimer.singleShot(
            0,
            lambda: self.route_map.highlight_feature(
                code, name, feature_type, station_code,
            ),
        )

    def _tab_changed(self, index: int) -> None:
        result_table = self.result_tab_indices.get(index)
        if result_table is not None:
            result_table.load_pending_csv()
        if index == self.element_tab_index:
            self.element_search.load_pending_csv()
        if index == self.map_tab_index:
            action = self.route_map.fit_route if self.route_map.route_items else self.route_map.fit_station
            QTimer.singleShot(0, action)

    def _raw_config_changed(self, _text: str = "") -> None:
        try:
            source = self._selected_signal_source()
        except ValueError:
            return
        if source not in ("whole_pack_hex", "record"):
            return
        config_path = self.raw_signal_config_path.edit.text().strip()
        try:
            if Path(config_path).suffix.lower() == ".ini":
                from tyd_digit_parser import load_digit
                load_digit(config_path)
                from map_digit_relation import find_digit_stations
                stations = find_digit_stations(config_path, self.map_path.edit.text().strip())
                if len(stations) == 1:
                    station = stations[0]
                    self.station_lookup_timer.stop()
                    self._station_lookup_pending = False
                    self._station_lookup_query = ""
                    self._set_station_candidates(stations, station["name"])
                    self.station_keyword.setCurrentIndex(0)
                    self.station_code.setText(station["station_code"])
                    self.stage_label.setText("已按Digit配置匹配站场：" + station["name"])
                return
            from raw_signal_decode import parse_config
            station, _, _ = parse_config(config_path)
        except (OSError, ValueError, KeyError, TypeError):
            return
        self.station_code.setText(station["code"][:7])

    def _selected_signal_source(self) -> str:
        source = next(key for key, button in self.signal_source_buttons.items() if button.isChecked())
        if source != "log_replay":
            return source
        selected_format = self.log_format.currentData()
        if selected_format != "auto":
            return selected_format
        paths = [item.strip() for line in self.log_path.edit.text().splitlines()
                 for item in line.split(";") if item.strip()]
        if not paths and Path(self.raw_signal_config_path.edit.text().strip()).suffix.lower() == ".ini":
            return "whole_pack_hex"
        return detect_replay_log_source(paths)

    def _signal_source_changed(self) -> None:
        try:
            source = self._selected_signal_source()
            detection_error = ""
        except ValueError as exc:
            source, detection_error = "log_replay", str(exc)
        combined = self.signal_source_buttons["log_replay"].isChecked()
        self.log_format.setVisible(combined)
        api = source == "signal_api"
        raw = source in ("whole_pack_hex", "record")
        local_states = source in ("yd", "tdcs")
        self.source_capability.setText(detection_error or (
            ("已识别：" + SIGNAL_SOURCE_OPTIONS[source][0] + "\n")
            if combined and source != "log_replay" else ""
        ) + ("" if detection_error else SIGNAL_SOURCE_OPTIONS[source][1]))
        self.signal_api_group.setVisible(api)
        self.log_path.setVisible(not api)
        self.log_path_label.setVisible(not api)
        self.log_path.setEnabled(not api)
        self.log_path.edit.setPlaceholderText({
            "yd": "replayYDSignal 日志；可多选并按时间拼接",
            "tdcs": "update cache 状态日志；可多选并按时间拼接",
            "whole_pack_hex": "whole_pack_hex 完整报文日志",
            "record": "收到监测互联互通全量数据包的 Record 日志",
        }.get(source, "选择 TDCS、whole_pack_hex 或 Record 日志；自动识别格式"))
        self.raw_signal_config_path.setVisible(raw)
        self.raw_signal_full_only_check.setVisible(source == "whole_pack_hex")
        self.station_filter_check.setVisible(local_states)
        self.station_filter_check.setEnabled(local_states)
        self.offline_check.setVisible(local_states)
        self.offline_check.setEnabled(local_states)
        self._toggle_source(self.offline_check.isChecked())
        if raw:
            self._raw_config_changed()

    def _toggle_source(self, offline: bool) -> None:
        try:
            local_states = self._selected_signal_source() in ("yd", "tdcs")
        except ValueError:
            local_states = False
        self.cache_path.setVisible(local_states and offline)
        self.db_group.setVisible(local_states and not offline)

    def _apply_signal_endpoint(self, index: int) -> None:
        option = self.signal_api_endpoint.itemData(index)
        if not isinstance(option, dict):
            return
        self.signal_api_endpoint.setToolTip(option.get("url", ""))
        self.signal_api_user.setText(option.get("username", ""))
        self.signal_api_password.setText(option.get("password", ""))

    def _restore_side_panel_on_drag(self, _position: int, index: int) -> None:
        """Restore the full configuration width when dragging a collapsed pane open."""
        if index != 1 or self.results_fullscreen:
            return
        sizes = self.main_splitter.sizes()
        if sizes[0] <= 4 or self.side_panel.minimumWidth() == SIDE_PANEL_WIDTH:
            return
        self.side_panel.setFixedWidth(SIDE_PANEL_WIDTH)
        self.main_splitter.setSizes([
            SIDE_PANEL_WIDTH, max(1, sum(sizes) - SIDE_PANEL_WIDTH),
        ])
        self.side_toggle_button.setText("收起")
        self.side_toggle_button.setToolTip("收起分析配置栏")

    def _toggle_side_panel(self) -> None:
        """Collapse the configuration pane while keeping a one-click restore."""
        if not hasattr(self, "main_splitter"):
            return
        sizes = self.main_splitter.sizes()
        collapsed = sizes[0] <= 4
        if collapsed:
            restore_width = SIDE_PANEL_WIDTH
            self.side_panel.setFixedWidth(SIDE_PANEL_WIDTH)
            self.main_splitter.setSizes([restore_width, max(1, sum(sizes) - restore_width)])
            self.side_toggle_button.setText("收起")
            self.side_toggle_button.setToolTip("收起分析配置栏")
        else:
            self.side_panel.setMinimumWidth(0)
            self.side_panel.setMaximumWidth(SIDE_PANEL_WIDTH)
            self.main_splitter.setSizes([0, sum(sizes)])
            self.side_toggle_button.setText("展开")
            self.side_toggle_button.setToolTip("展开分析配置栏")

    def _toggle_results_fullscreen(self) -> None:
        """让分析结果区域独占屏幕，并可无损恢复原布局。"""
        if self.results_fullscreen:
            self._exit_results_fullscreen()
            return

        self._results_previous_window_state = self.windowState()
        self._results_previous_splitter_sizes = self.main_splitter.sizes()
        self._results_previous_geometry = self.saveGeometry()
        self.results_fullscreen = True
        self.top_bar.hide()
        self.metrics_panel.hide()
        self.side_panel.hide()
        self.main_splitter.setContentsMargins(0, 0, 0, 0)
        self.fullscreen_button.setText("退出全屏")
        self.fullscreen_button.setIcon(
            self.style().standardIcon(QStyle.StandardPixmap.SP_TitleBarNormalButton)
        )
        self.fullscreen_button.setToolTip("退出全屏（Esc）")
        self.showFullScreen()
        self._refit_fullscreen_map()

    def _exit_results_fullscreen(self) -> None:
        if not self.results_fullscreen:
            return

        self.results_fullscreen = False
        previous_state = self._results_previous_window_state
        self.showNormal()
        if previous_state & Qt.WindowState.WindowFullScreen:
            self.showFullScreen()
        elif previous_state & Qt.WindowState.WindowMaximized:
            self.showMaximized()

        self.top_bar.show()
        self.metrics_panel.show()
        self.side_panel.show()
        self.main_splitter.setContentsMargins(16, 16, 16, 16)
        sizes = self._results_previous_splitter_sizes
        was_collapsed = bool(sizes) and sizes[0] <= 4
        if was_collapsed:
            self.side_panel.setMinimumWidth(0)
            self.side_panel.setMaximumWidth(SIDE_PANEL_WIDTH)
            self.main_splitter.setSizes([0, max(1, sum(sizes))])
            self.side_toggle_button.setText("展开")
            self.side_toggle_button.setToolTip("展开分析配置栏")
        else:
            self.side_panel.setFixedWidth(SIDE_PANEL_WIDTH)
            total = max(sum(sizes), self.main_splitter.width())
            self.main_splitter.setSizes([SIDE_PANEL_WIDTH, max(1, total - SIDE_PANEL_WIDTH)])
            self.side_toggle_button.setText("收起")
            self.side_toggle_button.setToolTip("收起分析配置栏")
        self.fullscreen_button.setText("全屏展示")
        self.fullscreen_button.setIcon(
            self.style().standardIcon(QStyle.StandardPixmap.SP_TitleBarMaxButton)
        )
        self.fullscreen_button.setToolTip("全屏显示分析结果（Esc 退出）")
        self._refit_fullscreen_map()

    def _refit_fullscreen_map(self) -> None:
        if self.tabs.currentIndex() != self.map_tab_index:
            return
        action = self.route_map.fit_route if self.route_map.route_items else self.route_map.fit_station
        QTimer.singleShot(0, action)

    def keyPressEvent(self, event: Any) -> None:  # noqa: N802 - Qt 命名约定
        if self.results_fullscreen and event.key() == Qt.Key.Key_Escape:
            self._exit_results_fullscreen()
            event.accept()
            return
        super().keyPressEvent(event)

    def _queue_station_lookup(self, text: str) -> None:
        self.station_lookup_timer.stop()
        index = self.station_keyword.findText(text)
        if index >= 0:
            self._apply_station_lookup(index)
            return
        self._station_lookup_pending = bool(text.strip())
        # Remove candidates for the previous keyword without changing the edit.
        self.station_keyword.completer().popup().hide()
        self._set_station_candidates([], text)
        self.station_keyword.lineEdit().setPlaceholderText("输入名称/编码自动搜索")
        self.station_keyword.setToolTip("")
        if text.strip():
            self.station_lookup_timer.start()

    def lookup_station(self) -> None:
        """Debounce typing and query in the background without locking the edit."""
        self.station_lookup_timer.stop()
        current_text = self.station_keyword.currentText().strip()
        if not current_text or self._station_lookup_closing:
            return
        index = self.station_keyword.findText(current_text)
        if index >= 0:
            self._apply_station_lookup(index)
            return
        if self.station_lookup_worker is not None:
            # Its finished handler will start the latest keyword if necessary.
            return
        self._station_lookup_pending = False
        self._station_lookup_query = current_text
        worker = StationLookupWorker(current_text, self)
        self.station_lookup_worker = worker
        worker.succeeded.connect(self._on_station_lookup_success)
        worker.failed.connect(self._on_station_lookup_failure)
        worker.finished.connect(self._finish_station_lookup)
        worker.finished.connect(worker.deleteLater)
        worker.start()

    def _finish_station_lookup(self) -> None:
        self.station_lookup_worker = None
        if self._station_lookup_closing:
            self.close()
            return
        current_text = self.station_keyword.currentText().strip()
        if (self._station_lookup_pending and current_text
                and current_text.casefold() != self._station_lookup_query.casefold()
                and not self.station_lookup_timer.isActive()):
            self.lookup_station()

    def _set_station_candidates(self, stations: object, text: str) -> None:
        editor = self.station_keyword.lineEdit()
        cursor = editor.cursorPosition()
        blocked = self.station_keyword.blockSignals(True)
        self.station_keyword.clear()
        for station in stations:
            name = station["name"] or "未命名站场"
            display = f"{name}（{station['code']}，站码 {station['station_code']}）"
            self.station_keyword.addItem(display, station["station_code"])
        self.station_keyword.setCurrentIndex(-1)
        self.station_keyword.setEditText(text)
        editor.setCursorPosition(min(cursor, len(text)))
        self.station_keyword.blockSignals(blocked)

    def _on_station_lookup_success(self, stations: object, notice: str) -> None:
        text = self.station_keyword.currentText()
        if self._station_lookup_closing or text.strip().casefold() != self._station_lookup_query.casefold():
            return
        self._set_station_candidates(stations, text)
        if stations:
            self.station_keyword.setToolTip("")
            # A completer popup keeps keyboard input in the editable field.
            if self.station_keyword.lineEdit().hasFocus():
                completer = self.station_keyword.completer()
                completer.setCompletionPrefix(text)
                completer.complete()
        else:
            self.station_keyword.setToolTip("未找到匹配站场，请继续输入名称或编码")
        if notice:
            self.stage_label.setText(notice)
        elif self.stage_label.text().startswith("站场查询失败"):
            self.stage_label.setText(f"找到 {len(stations)} 个匹配站场")

    def _on_station_lookup_failure(self, message: str) -> None:
        if (self._station_lookup_closing or self.station_keyword.currentText().strip().casefold()
                != self._station_lookup_query.casefold()):
            return
        self.station_keyword.setToolTip("站场查询失败：" + message)
        self.stage_label.setText("站场查询失败，请继续输入或按回车重试：" + message)

    def _apply_station_lookup(self, index: int) -> None:
        self.station_lookup_timer.stop()
        self._station_lookup_pending = False
        if index < 0:
            return
        station_code = self.station_keyword.itemData(index)
        if not station_code:
            return
        station_code = str(station_code)
        self.station_code.setText(station_code)

    def _apply_map_text_options(self) -> None:
        try:
            text_size = self._number(self.map_text_size, "平面图文字基准字号")
            visibility_zoom = self._number(
                self.map_text_visibility_zoom, "文字显隐缩放阈值"
            )
        except ValueError:
            return
        if hasattr(self, "route_map"):
            self.route_map.set_text_options(text_size, visibility_zoom)

    def _restore_settings(self) -> None:
        self.log_path.edit.setText(self.settings.value("log_path", ""))
        self.map_path.edit.setText(self.settings.value("map_path", ""))
        self.output_path.edit.setText(self.settings.value("output_path", "signal_route_output"))
        self.station_code.setText(self.settings.value("station_code", ""))
        self.station_filter_check.setChecked(
            self.settings.value("filter_station_logs", True, type=bool)
        )
        self.offline_check.setChecked(self.settings.value("use_offline_code_map", False, type=bool))
        self.cache_path.edit.setText(self.settings.value("cache_path", ""))
        self.raw_signal_config_path.edit.setText(self.settings.value("raw_signal_config", ""))
        self.raw_signal_full_only_check.setChecked(self.settings.value("raw_signal_full_only", False, type=bool))
        source = str(self.settings.value("signal_source", ""))
        if source in ("tdcs", "whole_pack_hex", "record"):
            log_format = source
            source = "log_replay"
        else:
            log_format = str(self.settings.value("log_format", "auto"))
        if source not in self.signal_source_buttons:
            if self.settings.value("use_raw_signal", False, type=bool):
                source, log_format = "log_replay", "whole_pack_hex"
            elif self.settings.value("use_signal_api", True, type=bool):
                source = "signal_api"
            else:
                source = "yd"
        index = self.log_format.findData(log_format)
        self.log_format.setCurrentIndex(max(0, index))
        self.signal_source_buttons[source].setChecked(True)
        self._signal_source_changed()
        self.pg_host.setText(self.settings.value("pg_host", "10.0.1.187"))
        self.pg_port.setText(self.settings.value("pg_port", "5432"))
        self.pg_db.setText(self.settings.value("pg_db", "teee_signal_dc"))
        self.pg_user.setText(self.settings.value("pg_user", "postgres"))
        self.map_text_size.setText(str(self.settings.value("map_text_size", "8")))
        self.map_text_visibility_zoom.setText(str(
            self.settings.value("map_text_visibility_zoom", "1500")
        ))
        saved_endpoint_key = str(self.settings.value("signal_api_endpoint_key", ""))
        legacy_url = str(self.settings.value("signal_api_url", ""))
        selected_index = -1
        for index, option in enumerate(self.signal_api_endpoints):
            if option["key"] == saved_endpoint_key or (
                    not saved_endpoint_key and option["url"] == legacy_url.rstrip("/")):
                selected_index = index
                break
        if selected_index < 0:
            selected_index = next(
                (index for index, option in enumerate(self.signal_api_endpoints)
                 if option["key"] == "gt_gw"),
                0,
            )
        self.signal_api_endpoint.setCurrentIndex(selected_index)
        self._apply_signal_endpoint(selected_index)

        saved_time = str(self.settings.value("signal_api_time", ""))
        parsed_time = QDateTime.fromString(saved_time, "yyyy-MM-dd HH:mm:ss")
        if parsed_time.isValid():
            self.signal_api_time.setDateTime(parsed_time)
        else:
            try:
                legacy_start = int(self.settings.value("signal_api_start_ts", ""))
                legacy_end = int(self.settings.value("signal_api_end_ts", ""))
            except (TypeError, ValueError):
                legacy_start = legacy_end = 0
            if legacy_start < legacy_end:
                self.signal_api_time.setDateTime(
                    QDateTime.fromSecsSinceEpoch((legacy_start + legacy_end) // 2)
                )
                self.signal_api_range_minutes.setValue(
                    max(1, (legacy_end - legacy_start + 119) // 120)
                )
        self.signal_api_range_minutes.setValue(int(
            self.settings.value(
                "signal_api_range_minutes", self.signal_api_range_minutes.value()
            )
        ))
        saved_api_user = str(self.settings.value("signal_api_user", ""))
        if saved_api_user:
            self.signal_api_user.setText(saved_api_user)
        self._apply_map_text_options()
        geometry = self.settings.value("geometry")
        if geometry:
            self.restoreGeometry(geometry)

    def _save_settings(self) -> None:
        for key, widget in (
            ("log_path", self.log_path.edit), ("map_path", self.map_path.edit),
            ("output_path", self.output_path.edit), ("station_code", self.station_code),
            ("pg_host", self.pg_host), ("pg_port", self.pg_port),
            ("pg_db", self.pg_db), ("pg_user", self.pg_user),
            ("map_text_size", self.map_text_size),
            ("map_text_visibility_zoom", self.map_text_visibility_zoom),
            ("signal_api_user", self.signal_api_user),
        ):
            self.settings.setValue(key, widget.text().strip())
        endpoint = self.signal_api_endpoint.currentData() or {}
        self.settings.setValue("signal_api_endpoint_key", endpoint.get("key", ""))
        self.settings.setValue(
            "signal_api_time", self.signal_api_time.dateTime().toString("yyyy-MM-dd HH:mm:ss")
        )
        self.settings.setValue(
            "signal_api_range_minutes", self.signal_api_range_minutes.value()
        )
        self.settings.setValue("filter_station_logs", self.station_filter_check.isChecked())
        source = next(key for key, button in self.signal_source_buttons.items() if button.isChecked())
        self.settings.setValue("log_format", self.log_format.currentData())
        self.settings.setValue("signal_source", source)
        self.settings.setValue("use_signal_api", source == "signal_api")
        self.settings.setValue("use_offline_code_map", self.offline_check.isChecked())
        self.settings.setValue("cache_path", self.cache_path.edit.text().strip())
        self.settings.setValue("raw_signal_full_only", self.raw_signal_full_only_check.isChecked())
        self.settings.setValue("use_raw_signal", source in ("whole_pack_hex", "record"))
        self.settings.setValue("raw_signal_config", self.raw_signal_config_path.edit.text().strip())
        geometry = (
            self._results_previous_geometry
            if self.results_fullscreen and self._results_previous_geometry is not None
            else self.saveGeometry()
        )
        self.settings.setValue("geometry", geometry)

    def _number(self, widget: QLineEdit, label: str, cast: type = float) -> Any:
        try:
            value = cast(widget.text().strip())
            if value <= 0:
                raise ValueError
            return value
        except ValueError as exc:
            raise ValueError(f"{label}必须是大于 0 的数字") from exc

    def _validate(self) -> Namespace:
        source = self._selected_signal_source()
        api_mode = source == "signal_api"
        raw_mode = source in ("whole_pack_hex", "record")
        log_values = [
            item.strip() for line in self.log_path.edit.text().splitlines()
            for item in line.split(";") if item.strip()
        ]
        # 在线模式完全使用接口快照；忽略本地日志框中可能残留的路径。
        log_paths = [] if api_mode else [Path(item) for item in log_values]
        map_dir = Path(self.map_path.edit.text().strip())
        output = self.output_path.edit.text().strip()
        digit_mapping = raw_mode and Path(self.raw_signal_config_path.edit.text().strip()).suffix.lower() == ".ini"
        if not api_mode and not log_paths and not digit_mapping:
            raise ValueError("请至少选择一份信号日志")
        invalid_logs = [str(path) for path in log_paths if not path.is_file()]
        if invalid_logs:
            raise ValueError("以下信号日志无效：" + "；".join(invalid_logs))
        if source == "log_replay":
            raise ValueError("未识别到日志格式，请检查日志内容或在日志格式中选择 TDCS、互通报文、Record")
        if not map_dir.is_dir():
            raise ValueError("请选择有效的地图文件夹")
        if not output:
            raise ValueError("请选择结果输出目录")
        raw_config = self.raw_signal_config_path.edit.text().strip() if raw_mode else None
        if raw_mode:
            try:
                if Path(raw_config or "").suffix.lower() == ".ini":
                    from tyd_digit_parser import load_digit
                    load_digit(raw_config or "")
                    if len(log_paths) > 1:
                        raise ValueError("Digit INI 模式一次只能选择一份日志")
                    raw_station = None
                else:
                    from raw_signal_decode import parse_config
                    raw_station, _, _ = parse_config(raw_config or "")
            except (OSError, ValueError, KeyError, TypeError) as exc:
                raise ValueError("请选择有效的原始信号配置 JSON 或 Digit INI：" + str(exc)) from exc
            if raw_station is not None and not self.station_code.text().strip():
                self.station_code.setText(raw_station["code"][:7])
            if raw_station is not None and self.station_code.text().strip() != raw_station["code"][:7]:
                raise ValueError("7位站码与原始信号配置不一致")
        station = self.station_code.text().strip()
        if len(station) != 7 or not station.isdigit():
            raise ValueError("请输入7位数字站码，例如 0923483")
        map_file = resolve_map_path(map_dir, station)
        offline = source in ("yd", "tdcs") and self.offline_check.isChecked()
        signal_api_option = self.signal_api_endpoint.currentData() if api_mode else {}
        signal_api_url = signal_api_option.get("url", "") if signal_api_option else ""
        signal_api_start_ts = signal_api_end_ts = None
        if api_mode:
            if not signal_api_url:
                raise ValueError("请选择信号回放局点")
            center = datetime.fromtimestamp(
                self.signal_api_time.dateTime().toSecsSinceEpoch()
            )
            signal_api_start_ts, signal_api_end_ts = history_signal_time_window(
                center, self.signal_api_range_minutes.value()
            )
        cache = self.cache_path.edit.text().strip() if offline and not raw_mode else None
        if not api_mode and not raw_mode and offline and not Path(cache or "").is_file():
            raise ValueError("离线模式下请选择有效的 code_map_cache.json")
        if not api_mode and not raw_mode and not offline and not self.pg_password.text() and not os.environ.get("SIGNAL_PG_PASSWORD"):
            raise ValueError("请输入数据库密码，或设置 SIGNAL_PG_PASSWORD 环境变量")
        map_text_size = self._number(self.map_text_size, "平面图文字基准字号")
        map_text_visibility_zoom = self._number(
            self.map_text_visibility_zoom, "文字显隐缩放阈值"
        )
        self.route_map.set_text_options(map_text_size, map_text_visibility_zoom)
        first_log = str(log_paths[0]) if log_paths else ""
        return Namespace(
            log=first_log, logs=[str(path) for path in log_paths],
            map=str(map_file), station_code=[station], output_dir=output,
            encoding="utf-8", signal_source=source,
            filter_station_logs=self.station_filter_check.isChecked() and source in ("yd", "tdcs"),
            raw_signal_config=raw_config,
            raw_signal_full_only=source == "record" or (raw_mode and self.raw_signal_full_only_check.isChecked()),
            code_map_json=cache, pg_host=self.pg_host.text().strip(),
            pg_port=5432 if (api_mode or raw_mode or offline) else int(self._number(self.pg_port, "端口", int)), pg_db=self.pg_db.text().strip(),
            pg_user=self.pg_user.text().strip(), pg_password=self.pg_password.text(),
            pg_schema="public", pg_table="t_signal_code_map", pg_tdcs_table="t_tdcs_signal_code_map",
            pg_timeout=10.0,
            route_window=self._number(self.route_window, "占用匹配窗口"),
            max_route_depth=self._number(self.max_depth, "拓扑最大深度", int), max_candidates=500,
            signal_open_timeout=self._number(self.signal_timeout, "信号开放超时"),
            switch_transition_timeout=self._number(self.switch_timeout, "道岔转换超时"),
            track_occupied_timeout=self._number(self.track_timeout, "轨道占用超时"),
            signal_api_url=signal_api_url,
            signal_api_name=(signal_api_option or {}).get("name", ""),
            signal_api_start_ts=signal_api_start_ts,
            signal_api_end_ts=signal_api_end_ts,
            signal_api_user=self.signal_api_user.text().strip() if api_mode else "",
            signal_api_password=self.signal_api_password.text() if api_mode else "",
            signal_api_timeout=30.0,
        )

    def start_analysis(self) -> None:
        try:
            args = self._validate()
        except ValueError as exc:
            QMessageBox.warning(self, "配置不完整", str(exc))
            return
        self._save_settings()
        self.current_map_file = args.map
        self.run_button.setEnabled(False)
        self.open_button.setEnabled(False)
        self.progress.setRange(0, 0)
        self.status_pill.setText("分析中")
        self.status_pill.setStyleSheet(
            "color:#e8ffff;background:#12666b;border:1px solid #2d8e91;border-radius:14px;padding:5px 13px;"
        )
        self.stage_label.setText("正在启动分析任务…")
        self.log_view.clear()
        self.log_view.append("<b>任务已启动</b>")
        self.log_view.append(f"信号来源：{SIGNAL_SOURCE_OPTIONS[args.signal_source][0]}")
        if args.signal_api_url:
            start_text = datetime.fromtimestamp(args.signal_api_start_ts).strftime(
                "%Y-%m-%d %H:%M:%S"
            )
            end_text = datetime.fromtimestamp(args.signal_api_end_ts).strftime(
                "%Y-%m-%d %H:%M:%S"
            )
            chunk_count = len(history_signal_time_chunks(
                args.signal_api_start_ts, args.signal_api_end_ts
            ))
            self.log_view.append(
                f"信号回放接口：{html.escape(args.signal_api_name)}（{html.escape(args.signal_api_url)}），"
                f"时间 {start_text} - {end_text}，共 {chunk_count} 个请求"
            )
        else:
            self.log_view.append(f"日志：共 {len(args.logs)} 份，按时间自动拼接")
        if args.signal_source == "record":
            self.log_view.append("Record 全量快照回放：快照之间保持上一时刻状态")
        elif args.raw_signal_config and args.raw_signal_full_only:
            self.log_view.append("仅全量信号回放：忽略增量更新，两次全量之间保持上次状态")
        if args.raw_signal_config:
            self.log_view.append("互通报文 / Record 全量日志：使用站场 JSON 或 Digit INI 解码，无需数据库；时间轴采用日志接收时间")
        if args.filter_station_logs:
            self.log_view.append(f"预筛：按站码 {args.station_code[0]} 提取本场信号日志")
        for index, log_file in enumerate(args.logs, 1):
            self.log_view.append(f"　{index}. {html.escape(log_file)}")
        self.log_view.append(f"整站地图：{args.map}")
        self.log_view.append(f"输出：{args.output_dir}")
        self.worker = AnalysisWorker(args, args.output_dir, self)
        self.worker.stage.connect(self._on_stage)
        self.worker.succeeded.connect(self._on_success)
        self.worker.failed.connect(self._on_failure)
        self.worker.finished.connect(self.worker.deleteLater)
        self.worker.start()

    def _on_stage(self, message: str) -> None:
        self.stage_label.setText(message)
        self.log_view.append(message)

    def _on_success(self, summary: dict, output_dir: str, prepared: dict | None = None) -> None:
        self.worker = None
        self.current_output = str(Path(output_dir).resolve())
        self.progress.setRange(0, 1)
        self.progress.setValue(1)
        self.run_button.setEnabled(True)
        self.open_button.setEnabled(True)
        self.status_pill.setText("分析完成")
        self.status_pill.setStyleSheet(
            "color:#e9fff4;background:#17633f;border:1px solid #2f805c;border-radius:14px;padding:5px 13px;"
        )
        self.stage_label.setText("分析完成，结果已载入")
        totals = summary.get("totals", {})
        frames = sum(x.get("frames", 0) for x in summary.get("stations", {}).values())
        actual = sum(x.get("actual_routes", 0) for x in summary.get("stations", {}).values())
        self.metric_frames.set_value(frames)
        self.metric_routes.set_value(totals.get("routes", 0))
        self.metric_actual.set_value(actual)
        self.metric_anomalies.set_value(totals.get("anomalies", 0))
        root = Path(self.current_output)
        for name, filename in TABLE_FILES.items():
            table = self.result_tables[name]
            if name == "进路分析":
                table.load_csv(root / filename)
            else:
                table.defer_csv(root / filename)
        self.full_signal_table.defer_csv(root / "full_signal_by_time.csv")
        current_table = self.result_tab_indices.get(self.tabs.currentIndex())
        if current_table is not None:
            current_table.load_pending_csv()
        self.element_search.defer_csv(root / "route_element_index.csv")
        station_codes = list(summary.get("stations", {}))
        station_prefix = summary.get("station_prefix") or (station_codes[0][:7] if station_codes else "")
        map_file = self.current_map_file or summary.get("map", "")
        if station_prefix and map_file:
            try:
                cache_path = root / "code_map_cache.json"
                if cache_path.exists():
                    self.route_map.set_code_map_cache(
                        json.loads(cache_path.read_text(encoding="utf-8"))
                    )
                self.route_map.load_station(map_file, station_prefix)
                self.route_map.load_signal_events(root / "signal_events.csv")
                self.route_map.load_track_events(root / "track_events.csv")
                self.route_map.load_switch_events(root / "switch_events.csv")
                self.route_map.load_anomalies(root / "anomalies.csv")
                self.route_map.load_frame_times(root / "frame_times.csv")
                if prepared and "map_error" in prepared:
                    raise ValueError(prepared["map_error"])
                if prepared and "frame_state_maps" in prepared:
                    self.route_map.apply_frame_state_maps(prepared["frame_state_maps"])
                else:
                    self.route_map.load_frame_state_maps(root / "frame_state_maps.csv")
            except Exception as exc:
                self.log_view.append(
                    "<span style='color:#b26a00'><b>平面图载入失败：</b>" + html.escape(str(exc)) + "</span>"
                )
        self.log_view.append("<span style='color:#087f5b'><b>分析成功。</b></span>")
        self.log_view.append("<pre>" + json.dumps(summary, ensure_ascii=False, indent=2) + "</pre>")
        if summary.get("mapping_only"):
            self.log_view.append(html.escape(summary["message"]))
        if summary.get("raw_signal_summary"):
            raw = summary["raw_signal_summary"]
            self.log_view.append(f"原始报文回放：{raw.get('uniqueFrames', 0)} 帧；核验明细见 raw_signal_decode_report.json")
            self.tabs.setCurrentIndex(self.map_tab_index)
            times = self.route_map._station_signal_change_times(station_prefix)
            if times:
                self.route_map.station_signal_mode = True
                first_full = raw.get("firstFullLogTime")
                initial_time = first_full if first_full in times else times[0]
                self.route_map.station_signal_frame_time = initial_time
                self.route_map._show_station_signal_frame(initial_time)
        else:
            self.tabs.setCurrentIndex(self.route_tab_index)

    def _on_failure(self, message: str, detail: str) -> None:
        self.worker = None
        self.progress.setRange(0, 1)
        self.progress.setValue(0)
        self.run_button.setEnabled(True)
        self.status_pill.setText("分析失败")
        self.status_pill.setStyleSheet(
            "color:#fff0ef;background:#8f332d;border:1px solid #ae5048;border-radius:14px;padding:5px 13px;"
        )
        self.stage_label.setText(message)
        self.log_view.append("<span style='color:#b42318'><b>分析失败：</b>" + message + "</span>")
        self.log_view.append("<pre>" + detail + "</pre>")
        self.tabs.setCurrentIndex(self.tabs.count() - 1)
        QMessageBox.critical(self, "分析失败", message)

    def open_output(self) -> None:
        if self.current_output:
            QDesktopServices.openUrl(QUrl.fromLocalFile(self.current_output))

    def closeEvent(self, event) -> None:  # noqa: N802 - Qt 命名约定
        if self.worker and self.worker.isRunning():
            QMessageBox.information(
                self, "任务正在运行", "分析线程尚未结束，请等待任务完成后再关闭窗口。"
            )
            event.ignore()
            return
        self.station_lookup_timer.stop()
        if self.station_lookup_worker is not None:
            self._station_lookup_closing = True
            self.station_lookup_worker.requestInterruption()
            self.hide()
            event.ignore()
            return
        self._save_settings()
        self.full_signal_table.shutdown()
        event.accept()


def main() -> int:
    configure_windows_app_identity()
    QApplication.setHighDpiScaleFactorRoundingPolicy(Qt.HighDpiScaleFactorRoundingPolicy.PassThrough)
    # X11 WM_CLASS uses a legacy string encoding: keep the identity ASCII.
    # Preserve the existing settings namespace independently of that identity.
    if sys.platform.startswith("linux"):
        QApplication.setDesktopFileName(APP_ID)
    app = QApplication([APP_ID, *sys.argv[1:]])
    app.setApplicationName(APP_ID)
    app.setApplicationDisplayName(APP_TITLE)
    app.setOrganizationName(ORG_NAME)
    app_icon = QIcon(str(application_icon_path()))
    app.setWindowIcon(app_icon)
    app.setStyle("Fusion")
    configure_chinese_font(app)
    window = MainWindow()
    window.setWindowIcon(app_icon)
    window.show()
    return app.exec()


if __name__ == "__main__":
    raise SystemExit(main())
