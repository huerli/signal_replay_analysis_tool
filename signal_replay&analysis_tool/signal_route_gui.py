#!/usr/bin/env python3
"""铁路信号进路分析器 - PySide6 图形界面。"""

from __future__ import annotations

import csv
import html
import json
import os
import sys
import traceback
from argparse import Namespace
from pathlib import Path
from typing import Any

try:
    from PySide6.QtCore import QSettings, QSize, Qt, QThread, QTimer, QUrl, Signal
    from PySide6.QtGui import QColor, QDesktopServices, QFont, QFontDatabase, QIcon, QStandardItem, QStandardItemModel
    from PySide6.QtWidgets import (
        QApplication, QCheckBox, QComboBox, QFileDialog, QFormLayout, QFrame,
        QGridLayout, QGroupBox, QHBoxLayout, QHeaderView, QLabel, QLineEdit,
        QMainWindow, QMessageBox, QProgressBar, QPushButton, QScrollArea,
        QSizePolicy, QSplitter, QStackedWidget, QStyle, QTableView, QTabWidget,
        QTextBrowser, QToolButton, QVBoxLayout, QWidget,
    )
except ImportError as exc:  # pragma: no cover - 为未安装 Qt 的机器提供明确提示
    raise SystemExit(
        "缺少 PySide6。请先执行：python -m pip install -r requirements_signal_gui.txt"
    ) from exc

try:
    from signal_route_extractor import analyze, resolve_map_path
    from signal_route_map import RouteMapPanel
except ImportError as exc:
    raise SystemExit("找不到分析或地图模块，请将 signal_route_*.py 放在同一目录。") from exc


APP_TITLE = "铁路信号进路分析器"
ORG_NAME = "TEEE"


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
QLineEdit, QComboBox {
    min-height: 34px; padding: 0 10px;
    background: #fbfdff; border: 1px solid #ccd8e4; border-radius: 6px;
    selection-background-color: #13a6a6;
}
QLineEdit:focus, QComboBox:focus { border: 1px solid #159b9b; background: #ffffff; }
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
    "route_id": "进路唯一编码", "route_sequence": "序号", "station_code": "站场码",
    "station_name": "站场", "signal_source": "信号源", "open_signal": "始端信号", "open_signal_code": "信号编码",
    "approach_track_circuits": "始端外方接近区段", "approach_track_circuit_codes": "接近区段编码",
    "open_time": "进路最全/开放时间", "close_time": "进路结束时间", "end_signals": "终端信号",
    "end_signal_codes": "终端编码", "via_signals": "接续信号",
    "route_set_start_time": "开始办理时间", "route_before_time": "完整开放前时刻",
    "route_full_open_time": "进路最全时刻", "route_after_time": "开放后/首次走行时刻",
    "route_release_start_time": "开始解锁时间", "route_end_time": "本批全部关闭时间",
    "route_group_signal_count": "同批信号数", "route_full_open_signal_count": "最全时开放信号数",
    "complete_route_ids": "完整进路所含基本进路", "complete_route_segment_count": "基本进路段数",
    "complete_signal_chain": "完整进路信号链", "complete_signal_chain_codes": "完整信号链编码",
    "complete_track_circuits": "完整进路轨道链", "complete_track_circuit_codes": "完整轨道链编码",
    "complete_required_switches": "完整进路道岔条件", "complete_required_switch_codes": "完整道岔条件编码",
    "complete_end_signals": "完整进路终端信号", "complete_end_signal_codes": "完整进路终端编码",
    "complete_route_full_open_time": "完整进路最全时刻", "complete_route_end_time": "完整进路结束时间",
    "via_signal_codes": "接续信号编码", "signal_chain": "完整信号链",
    "signal_chain_codes": "完整信号链编码", "track_circuits": "轨道电路路径",
    "track_circuit_codes": "轨道电路编码", "required_switches": "道岔条件",
    "required_switch_codes": "道岔条件编码", "occupied_sequence": "实际占用序列",
    "evidence_track_codes": "占用证据编码", "evidence_times": "占用证据时间",
    "matched_occupancy_count": "占用匹配数", "candidate_count": "候选数",
    "route_kind": "判定", "confidence": "可信度", "notes": "说明",
    "time": "时间", "object_name": "设备名称", "object_code": "地图编码", "index": "码位序号",
    "old_value": "原值", "new_value": "新值", "old_state": "原状态", "new_state": "新状态",
    "category": "异常类别", "detail": "异常详情",
    "element_type": "要素类型", "element_code": "要素编码", "element_name": "要素名称",
    "role": "参与角色", "required_state": "要求状态", "evidence_time": "证据时间",
}

TABLE_FILES = {
    "进路分析": "route_events.csv",
    "信号事件": "signal_events.csv",
    "道岔事件": "switch_events.csv",
    "轨道事件": "track_events.csv",
    "异常检测": "anomalies.csv",
}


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

    def __init__(self, name: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.name = name
        self.rows: list[dict[str, str]] = []
        self.headers: list[str] = []
        self.model = QStandardItemModel(self)
        self.proxy_rows: list[int] = []

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 8, 0, 0)
        layout.setSpacing(8)
        toolbar = QHBoxLayout()
        self.search = QLineEdit()
        self.search.setPlaceholderText("搜索当前表格…")
        self.search.setClearButtonEnabled(True)
        self.search.textChanged.connect(self.apply_filter)
        toolbar.addWidget(self.search, 1)
        self.kind_filter = QComboBox()
        self.kind_filter.addItems(["全部判定", "实际走行进路", "候选进路", "未解析"])
        self.kind_filter.currentTextChanged.connect(self.apply_filter)
        self.kind_filter.setVisible(name == "进路分析")
        toolbar.addWidget(self.kind_filter)
        self.count_label = QLabel("0 条")
        self.count_label.setObjectName("muted")
        toolbar.addWidget(self.count_label)
        self.copy_button = QPushButton("复制整条记录")
        self.copy_button.setEnabled(False)
        self.copy_button.setVisible(name == "进路分析")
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
        self.table.doubleClicked.connect(self._activate_current)
        splitter.addWidget(self.table)
        self.detail = QTextBrowser()
        self.detail.setPlaceholderText("选择一行查看完整内容")
        self.detail.setMaximumHeight(170)
        splitter.addWidget(self.detail)
        splitter.setSizes([560, 130])
        layout.addWidget(splitter, 1)

    def load_csv(self, path: Path) -> None:
        self.rows, self.headers = [], []
        if path.exists():
            with path.open("r", encoding="utf-8-sig", newline="") as fh:
                reader = csv.DictReader(fh)
                self.headers = reader.fieldnames or []
                self.rows = list(reader)
        if self.name == "进路分析":
            # Keep the complete route chain visible without horizontal scrolling:
            # station -> complete signal chain -> start signal.
            chain_field = "complete_signal_chain"
            self.headers = [field for field in self.headers if field != chain_field]
            insert_at = self.headers.index("station_name") + 1 if "station_name" in self.headers else 0
            self.headers.insert(insert_at, chain_field)
        self.apply_filter()

    def apply_filter(self) -> None:
        query = self.search.text().strip().lower()
        kind = self.kind_filter.currentText()
        selected: list[int] = []
        for index, row in enumerate(self.rows):
            if query and query not in " ".join(str(v).lower() for v in row.values()):
                continue
            if self.name == "进路分析" and kind != "全部判定" and row.get("route_kind") != kind:
                continue
            selected.append(index)
        self.proxy_rows = selected
        sorting = self.table.isSortingEnabled()
        self.table.setSortingEnabled(False)
        selection_model = self.table.selectionModel()
        selection_model.blockSignals(True)
        self.model.clear()
        self.model.setHorizontalHeaderLabels([FIELD_TITLES.get(x, x) for x in self.headers])
        for source_index in selected:
            row = self.rows[source_index]
            items: list[QStandardItem] = []
            for field in self.headers:
                value = row.get(field, "")
                if field == "complete_signal_chain" and not value:
                    value = row.get("signal_chain", "")
                item = QStandardItem(str(value))
                item.setEditable(False)
                item.setData(source_index, Qt.ItemDataRole.UserRole)
                if field in {"complete_signal_chain", "signal_chain", "track_circuits", "complete_track_circuits"}:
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
                items.append(item)
            self.model.appendRow(items)
        self.table.setSortingEnabled(sorting)
        selection_model.blockSignals(False)
        self.count_label.setText(f"{len(selected):,} 条")
        self._adjust_columns()
        self.detail.clear()
        self.copy_button.setEnabled(False)

    def _adjust_columns(self) -> None:
        header = self.table.horizontalHeader()
        for col, field in enumerate(self.headers):
            if field == "complete_signal_chain":
                header.setSectionResizeMode(col, QHeaderView.ResizeMode.Interactive)
                self.table.setColumnWidth(col, 360)
            elif field in {"notes", "detail", "track_circuits", "occupied_sequence", "required_switches"}:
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
        for field in self.headers:
            value = row.get(field, "")
            if value:
                parts.append(
                    f"<tr><td style='color:#64748b;padding:4px 12px 4px 0;white-space:nowrap'>"
                    f"{html.escape(FIELD_TITLES.get(field, field))}</td>"
                    f"<td style='padding:4px 0'>{html.escape(str(value))}</td></tr>"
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

    def select_route(self, route_id: str) -> bool:
        self.search.clear()
        if self.name == "进路分析":
            self.kind_filter.setCurrentIndex(0)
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
        self.keyword.textChanged.connect(self.apply_filter)
        self.type_filter.currentTextChanged.connect(self.apply_filter)
        self.role_filter.currentTextChanged.connect(self.apply_filter)

    def load_csv(self, path: Path) -> None:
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
        for source_index in selected:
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
        self.table.setSortingEnabled(sorting)
        self.count_label.setText(f"{len(selected):,} 条")
        header = self.table.horizontalHeader()
        for col, field in enumerate(self.headers):
            header.setSectionResizeMode(
                col, QHeaderView.ResizeMode.Stretch if field in {"route_id", "element_code"}
                else QHeaderView.ResizeMode.ResizeToContents
            )

    def search_feature(self, feature_type: str, code: str, name: str = "") -> None:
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
    succeeded = Signal(dict, str)
    failed = Signal(str, str)
    stage = Signal(str)

    def __init__(self, args: Namespace, output_dir: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.args = args
        self.output_dir = output_dir

    def run(self) -> None:
        try:
            self.stage.emit("正在读取码位表并建立站场拓扑…")
            summary = analyze(self.args)
            self.stage.emit("正在载入分析结果…")
            self.succeeded.emit(summary, self.output_dir)
        except Exception as exc:  # 后台线程必须将详细错误带回主线程
            self.failed.emit(str(exc), traceback.format_exc())


class PathRow(QWidget):
    def __init__(self, placeholder: str, mode: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.mode = mode
        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(6)
        self.edit = QLineEdit()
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
            value, _ = QFileDialog.getOpenFileName(self, "选择码位缓存", start, "JSON (*.json);;所有文件 (*)")
        if value:
            self.edit.setText(value)
            self.edit.setToolTip(value.replace("; ", "\n"))


class MainWindow(QMainWindow):
    def __init__(self):
        super().__init__()
        self.settings = QSettings(ORG_NAME, "SignalRouteAnalyzer")
        self.worker: AnalysisWorker | None = None
        self.current_output = ""
        self.current_map_file = ""
        self.setWindowTitle(APP_TITLE)
        self.setMinimumSize(1120, 720)
        self.resize(1460, 900)
        self.setStyleSheet(APP_STYLE)
        self._build_ui()
        self._restore_settings()

    def _build_ui(self) -> None:
        root = QWidget()
        root.setObjectName("root")
        self.setCentralWidget(root)
        root_layout = QVBoxLayout(root)
        root_layout.setContentsMargins(0, 0, 0, 0)
        root_layout.setSpacing(0)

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

        body = QHBoxLayout()
        body.setContentsMargins(16, 16, 16, 16)
        body.setSpacing(14)
        root_layout.addLayout(body, 1)
        body.addWidget(self._build_side_panel())
        body.addWidget(self._build_content(), 1)

    def _build_side_panel(self) -> QWidget:
        outer = QFrame()
        outer.setObjectName("sidePanel")
        outer.setFixedWidth(390)
        outer_layout = QVBoxLayout(outer)
        outer_layout.setContentsMargins(0, 0, 0, 0)
        scroll = QScrollArea()
        scroll.setWidgetResizable(True)
        scroll.setFrameShape(QFrame.Shape.NoFrame)
        scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        panel = QWidget()
        layout = QVBoxLayout(panel)
        layout.setContentsMargins(18, 18, 18, 18)
        layout.setSpacing(10)

        title = QLabel("分析配置")
        title.setObjectName("sectionTitle")
        layout.addWidget(title)
        hint = QLabel("可选择多份日志，程序按帧时间自动拼接后再分析。")
        hint.setObjectName("sectionHint")
        layout.addWidget(hint)

        form = QFormLayout()
        form.setFieldGrowthPolicy(QFormLayout.FieldGrowthPolicy.AllNonFixedFieldsGrow)
        form.setLabelAlignment(Qt.AlignmentFlag.AlignLeft)
        form.setVerticalSpacing(9)
        self.log_path = PathRow("signal-data-service / TDCS signal-forward-server 日志", "log")
        self.map_path = PathRow("包含 <7位站码>.map 的文件夹", "map_dir")
        self.output_path = PathRow("结果输出目录", "dir")
        self.station_code = QLineEdit()
        self.station_code.setPlaceholderText("如 0923483")
        self.station_code.setMaxLength(7)
        form.addRow("信号/TDCS日志（可多选）", self.log_path)
        form.addRow("地图文件夹", self.map_path)
        form.addRow("7位站码", self.station_code)
        form.addRow("输出目录", self.output_path)
        layout.addLayout(form)

        self.offline_check = QCheckBox("使用离线码位缓存（不连接数据库）")
        self.offline_check.toggled.connect(self._toggle_source)
        layout.addWidget(self.offline_check)
        self.cache_path = PathRow("code_map_cache.json", "json")
        layout.addWidget(self.cache_path)

        self.db_group = QGroupBox("数据库连接")
        db_form = QFormLayout(self.db_group)
        db_form.setVerticalSpacing(8)
        self.pg_host = QLineEdit("10.0.1.187")
        self.pg_port = QLineEdit("5432")
        self.pg_db = QLineEdit("teee_signal_dc")
        self.pg_user = QLineEdit("postgres")
        self.pg_password = QLineEdit()
        self.pg_password.setEchoMode(QLineEdit.EchoMode.Password)
        self.pg_password.setPlaceholderText("仅本次运行使用，不保存")
        db_form.addRow("主机", self.pg_host)
        db_form.addRow("端口", self.pg_port)
        db_form.addRow("数据库", self.pg_db)
        db_form.addRow("用户", self.pg_user)
        db_form.addRow("密码", self.pg_password)
        layout.addWidget(self.db_group)

        self.advanced = QGroupBox("高级参数")
        self.advanced.setCheckable(True)
        self.advanced.setChecked(False)
        advanced_form = QFormLayout(self.advanced)
        self.route_window = QLineEdit("300")
        self.max_depth = QLineEdit("128")
        self.signal_timeout = QLineEdit("300")
        self.switch_timeout = QLineEdit("10")
        self.track_timeout = QLineEdit("600")
        self.map_text_size = QLineEdit("8")
        self.map_text_visibility_zoom = QLineEdit("1500")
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
        self._toggle_source(False)
        return outer

    def _build_content(self) -> QWidget:
        content = QWidget()
        layout = QVBoxLayout(content)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(12)
        metric_layout = QGridLayout()
        metric_layout.setSpacing(10)
        self.metric_frames = MetricCard("有效日志帧", "#168aad")
        self.metric_routes = MetricCard("信号开放进路", "#13a6a6")
        self.metric_actual = MetricCard("有轨道占用证据", "#2b9348")
        self.metric_anomalies = MetricCard("检测异常", "#e07a5f")
        for col, card in enumerate((self.metric_frames, self.metric_routes, self.metric_actual, self.metric_anomalies)):
            metric_layout.addWidget(card, 0, col)
            metric_layout.setColumnStretch(col, 1)
        layout.addLayout(metric_layout)

        card = QFrame()
        card.setObjectName("contentCard")
        card_layout = QVBoxLayout(card)
        card_layout.setContentsMargins(16, 12, 16, 14)
        header = QHBoxLayout()
        title = QLabel("分析结果")
        title.setObjectName("sectionTitle")
        header.addWidget(title)
        header.addStretch()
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
        self.route_map = RouteMapPanel()
        self.map_tab_index = self.tabs.addTab(self.route_map, "站场平面图")
        self.element_search = ElementSearchPanel()
        self.element_tab_index = self.tabs.addTab(self.element_search, "要素反查")
        for name in TABLE_FILES:
            if name == "进路分析":
                continue
            table = ResultTable(name)
            self.result_tables[name] = table
            self.tabs.addTab(table, name)
        route_table.rowSelected.connect(self.route_map.highlight_route)
        route_table.rowActivated.connect(self._show_route_map)
        self.element_search.routeActivated.connect(self._activate_route)
        self.tabs.currentChanged.connect(self._tab_changed)
        self.log_view = QTextBrowser()
        self.log_view.setPlaceholderText("运行信息将在这里显示")
        self.tabs.addTab(self.log_view, "运行记录")
        card_layout.addWidget(self.tabs, 1)
        layout.addWidget(card, 1)
        return content

    def _show_route_map(self, row: dict[str, str]) -> None:
        self.tabs.setCurrentIndex(self.map_tab_index)
        self.route_map.highlight_route(row)

    def _activate_route(self, route_id: str) -> None:
        route_table = self.result_tables["进路分析"]
        if route_table.select_route(route_id):
            self.tabs.setCurrentIndex(self.map_tab_index)

    def _tab_changed(self, index: int) -> None:
        if index == self.map_tab_index:
            action = self.route_map.fit_route if self.route_map.route_items else self.route_map.fit_station
            QTimer.singleShot(0, action)

    def _toggle_source(self, offline: bool) -> None:
        self.cache_path.setVisible(offline)
        self.db_group.setVisible(not offline)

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
        self.pg_host.setText(self.settings.value("pg_host", "10.0.1.187"))
        self.pg_port.setText(self.settings.value("pg_port", "5432"))
        self.pg_db.setText(self.settings.value("pg_db", "teee_signal_dc"))
        self.pg_user.setText(self.settings.value("pg_user", "postgres"))
        self.map_text_size.setText(str(self.settings.value("map_text_size", "8")))
        self.map_text_visibility_zoom.setText(str(
            self.settings.value("map_text_visibility_zoom", "1500")
        ))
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
        ):
            self.settings.setValue(key, widget.text().strip())
        self.settings.setValue("geometry", self.saveGeometry())

    def _number(self, widget: QLineEdit, label: str, cast: type = float) -> Any:
        try:
            value = cast(widget.text().strip())
            if value <= 0:
                raise ValueError
            return value
        except ValueError as exc:
            raise ValueError(f"{label}必须是大于 0 的数字") from exc

    def _validate(self) -> Namespace:
        log_values = [
            item.strip() for line in self.log_path.edit.text().splitlines()
            for item in line.split(";") if item.strip()
        ]
        log_paths = [Path(item) for item in log_values]
        map_dir = Path(self.map_path.edit.text().strip())
        output = self.output_path.edit.text().strip()
        if not log_paths:
            raise ValueError("请至少选择一份信号日志")
        invalid_logs = [str(path) for path in log_paths if not path.is_file()]
        if invalid_logs:
            raise ValueError("以下信号日志无效：" + "；".join(invalid_logs))
        if not map_dir.is_dir():
            raise ValueError("请选择有效的地图文件夹")
        if not output:
            raise ValueError("请选择结果输出目录")
        station = self.station_code.text().strip()
        if len(station) != 7 or not station.isdigit():
            raise ValueError("请输入7位数字站码，例如 0923483")
        map_file = resolve_map_path(map_dir, station)
        offline = self.offline_check.isChecked()
        cache = self.cache_path.edit.text().strip() if offline else None
        if offline and not Path(cache or "").is_file():
            raise ValueError("离线模式下请选择有效的 code_map_cache.json")
        if not offline and not self.pg_password.text() and not os.environ.get("SIGNAL_PG_PASSWORD"):
            raise ValueError("请输入数据库密码，或设置 SIGNAL_PG_PASSWORD 环境变量")
        map_text_size = self._number(self.map_text_size, "平面图文字基准字号")
        map_text_visibility_zoom = self._number(
            self.map_text_visibility_zoom, "文字显隐缩放阈值"
        )
        self.route_map.set_text_options(map_text_size, map_text_visibility_zoom)
        return Namespace(
            log=str(log_paths[0]), logs=[str(path) for path in log_paths],
            map=str(map_file), station_code=[station], output_dir=output,
            encoding="utf-8", code_map_json=cache, pg_host=self.pg_host.text().strip(),
            pg_port=int(self._number(self.pg_port, "端口", int)), pg_db=self.pg_db.text().strip(),
            pg_user=self.pg_user.text().strip(), pg_password=self.pg_password.text(),
            pg_schema="public", pg_table="t_signal_code_map", pg_tdcs_table="t_tdcs_signal_code_map",
            pg_timeout=10.0,
            route_window=self._number(self.route_window, "占用匹配窗口"),
            max_route_depth=self._number(self.max_depth, "拓扑最大深度", int), max_candidates=500,
            signal_open_timeout=self._number(self.signal_timeout, "信号开放超时"),
            switch_transition_timeout=self._number(self.switch_timeout, "道岔转换超时"),
            track_occupied_timeout=self._number(self.track_timeout, "轨道占用超时"),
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
        self.log_view.append(f"日志：共 {len(args.logs)} 份，按时间自动拼接")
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

    def _on_success(self, summary: dict, output_dir: str) -> None:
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
            self.result_tables[name].load_csv(root / filename)
        self.element_search.load_csv(root / "route_element_index.csv")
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
                self.route_map.load_frame_times(root / "frame_times.csv")
            except Exception as exc:
                self.log_view.append(
                    "<span style='color:#b26a00'><b>平面图载入失败：</b>" + html.escape(str(exc)) + "</span>"
                )
        self.log_view.append("<span style='color:#087f5b'><b>分析成功。</b></span>")
        self.log_view.append("<pre>" + json.dumps(summary, ensure_ascii=False, indent=2) + "</pre>")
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
        self._save_settings()
        event.accept()


def main() -> int:
    QApplication.setHighDpiScaleFactorRoundingPolicy(Qt.HighDpiScaleFactorRoundingPolicy.PassThrough)
    app = QApplication(sys.argv)
    app.setApplicationName(APP_TITLE)
    app.setOrganizationName(ORG_NAME)
    app.setStyle("Fusion")
    configure_chinese_font(app)
    window = MainWindow()
    window.show()
    return app.exec()


if __name__ == "__main__":
    raise SystemExit(main())
