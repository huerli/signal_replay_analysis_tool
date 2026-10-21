"""Paged, disk-backed viewer for Digit snapshots; CSV work stays off the GUI thread."""
from __future__ import annotations

import csv
import json
import os
import sqlite3
import tempfile
from array import array
from pathlib import Path

from PySide6.QtCore import QAbstractTableModel, QEvent, QModelIndex, Qt, QThread, QTimer, Signal
from PySide6.QtWidgets import (QComboBox, QFileDialog, QHBoxLayout, QHeaderView,
                             QLabel, QLineEdit, QPushButton, QTableView, QVBoxLayout, QWidget)


class CsvWorker(QThread):
    ready = Signal(object)
    failed = Signal(str)

    def __init__(self, path):
        super().__init__()
        self.path = str(path)
        self.output_path = None

    def run(self):
        path = None
        connection = None
        try:
            handle, path = tempfile.mkstemp(prefix='digit_snapshot_', suffix='.sqlite')
            os.close(handle)
            connection = sqlite3.connect(path)
            connection.execute('CREATE TABLE signals (id INTEGER PRIMARY KEY, metadata TEXT, payload TEXT)')
            with open(self.path, encoding='utf-8-sig', newline='') as source:
                reader = csv.reader(source)
                headers = next(reader, [])
                if len(headers) < 6:
                    raise ValueError('CSV 需要前六个信号配置列（index、name、ad、point_type、inverted、unit）')
                count = 0
                batch = []
                for row in reader:
                    if self.isInterruptionRequested():
                        return
                    if not row:
                        continue
                    count += 1
                    batch.append((count, json.dumps(row[:6], ensure_ascii=False), json.dumps(row, ensure_ascii=False)))
                    if len(batch) == 500:
                        connection.executemany('INSERT INTO signals VALUES (?, ?, ?)', batch)
                        batch.clear()
                connection.executemany('INSERT INTO signals VALUES (?, ?, ?)', batch)
                connection.commit()
            if not self.isInterruptionRequested():
                self.output_path = path
                self.ready.emit((path, headers, count))
                path = None  # Receiver owns the database after delivery.
        except Exception as exc:
            self.failed.emit(str(exc))
        finally:
            if connection:
                connection.close()
            if path:
                Path(path).unlink(missing_ok=True)


class SearchWorker(QThread):
    ready = Signal(object)
    failed = Signal(str)

    def __init__(self, path, query, exact, filters=()):
        super().__init__()
        self.path, self.query, self.exact = path, query.casefold(), exact
        self.filters = filters

    def run(self):
        try:
            result = array('q')
            with sqlite3.connect(self.path) as connection:
                field = 'payload' if any(column >= 6 for column, _, _ in self.filters) else 'metadata'
                for row_id, metadata in connection.execute(f'SELECT id, {field} FROM signals ORDER BY id'):
                    if self.isInterruptionRequested():
                        return
                    cells = [str(cell).casefold() for cell in json.loads(metadata)]
                    if self.query and not any(self.query == cell if self.exact else self.query in cell for cell in cells[:6]):
                        continue
                    if all(any(value == (cells[column] if column < len(cells) else '') if exact
                               else value in (cells[column] if column < len(cells) else '')
                               for value in values) for column, values, exact in self.filters):
                        result.append(row_id)
            if not self.isInterruptionRequested():
                self.ready.emit(result)
        except Exception as exc:
            self.failed.emit(str(exc))


class SnapshotModel(QAbstractTableModel):
    PAGE_SIZE = 200

    def __init__(self, parent=None):
        super().__init__(parent)
        self.headers, self.rows = [], []
        self.connection = None
        self.total = self.page = 0
        self.matches = None

    def set_source(self, path, headers, total):
        self.close()
        self.connection = sqlite3.connect(path)
        self.headers, self.total, self.matches = headers, total, None
        self.set_page(0)

    def close(self):
        if self.connection:
            self.connection.close()
            self.connection = None

    def clear(self):
        self.beginResetModel()
        self.close()
        self.headers, self.rows = [], []
        self.total = self.page = 0
        self.matches = None
        self.endResetModel()

    @property
    def result_count(self):
        return self.total if self.matches is None else len(self.matches)

    def set_page(self, page):
        self.beginResetModel()
        self.page = max(0, min(page, max(0, (self.result_count - 1) // self.PAGE_SIZE)))
        self.rows = []
        if self.connection:
            start = self.page * self.PAGE_SIZE
            ids = range(start + 1, min(start + self.PAGE_SIZE, self.total) + 1) if self.matches is None else self.matches[start:start + self.PAGE_SIZE]
            ids = list(ids)
            if ids:
                marks = ','.join('?' for _ in ids)
                self.rows = [json.loads(row[0]) for row in self.connection.execute(f'SELECT payload FROM signals WHERE id IN ({marks}) ORDER BY id', ids)]
        self.endResetModel()

    def rowCount(self, parent=QModelIndex()):
        return 0 if parent.isValid() else len(self.rows)

    def columnCount(self, parent=QModelIndex()):
        return 0 if parent.isValid() else len(self.headers)

    def data(self, index, role=Qt.DisplayRole):
        if index.isValid() and role == Qt.DisplayRole:
            row = self.rows[index.row()]
            return row[index.column()] if index.column() < len(row) else ''
        return None

    def headerData(self, section, orientation, role=Qt.DisplayRole):
        if role == Qt.DisplayRole:
            return self.headers[section] if orientation == Qt.Horizontal else self.page * self.PAGE_SIZE + section + 1
        return None


class FrozenSignalView(QTableView):
    """Keep Digit metadata visible above the horizontally scrolling time grid."""
    def __init__(self, model, parent=None):
        super().__init__(parent)
        self.setModel(model)
        self.frozen = QTableView(self)
        self.frozen.setModel(model)
        self.frozen.setSelectionModel(self.selectionModel())
        self.frozen.setFocusPolicy(Qt.NoFocus)
        self.frozen.verticalHeader().hide()
        self.frozen.setHorizontalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
        self.frozen.setVerticalScrollBarPolicy(Qt.ScrollBarAlwaysOff)
        self.frozen.setWordWrap(False)
        self.setHorizontalScrollMode(QTableView.ScrollPerPixel)
        self.viewport().installEventFilter(self)
        self.frozen.viewport().installEventFilter(self)
        self.setVerticalScrollMode(QTableView.ScrollPerPixel)
        self.frozen.setVerticalScrollMode(QTableView.ScrollPerPixel)
        self.verticalScrollBar().valueChanged.connect(self.frozen.verticalScrollBar().setValue)
        self.frozen.verticalScrollBar().valueChanged.connect(self.verticalScrollBar().setValue)
        self.horizontalHeader().sectionResized.connect(self._column_resized)
        self.frozen.horizontalHeader().sectionResized.connect(self._frozen_column_resized)
        self.verticalHeader().sectionResized.connect(
            lambda row, old, size: self.frozen.setRowHeight(row, size))
        self.verticalHeader().geometriesChanged.connect(self._geometry)
        model.modelReset.connect(self._refresh_frozen)
        self._refresh_frozen()

    def eventFilter(self, watched, event):
        if (event.type() == QEvent.Wheel
                and event.modifiers() & Qt.ShiftModifier
                and watched in (self.viewport(), self.frozen.viewport())):
            pixels = event.pixelDelta()
            angle = event.angleDelta()
            delta = pixels.x() or pixels.y() or angle.x() or angle.y()
            bar = self.horizontalScrollBar()
            if pixels.isNull():
                delta = delta / 120 * 40
            bar.setValue(bar.value() - round(delta))
            event.accept()
            return True
        return super().eventFilter(watched, event)

    def _refresh_frozen(self):
        for column in range(self.model().columnCount()):
            self.frozen.setColumnHidden(column, column >= 6)
            if column < 6:
                self.frozen.setColumnWidth(column, self.columnWidth(column))
        self.frozen.verticalHeader().setDefaultSectionSize(self.verticalHeader().defaultSectionSize())
        self.frozen.setVisible(self.model().columnCount() > 0)
        self._geometry()

    def _column_resized(self, column, old, size):
        if column < 6:
            self.frozen.setColumnWidth(column, size)
            self._geometry()

    def _frozen_column_resized(self, column, old, size):
        if column < 6:
            self.setColumnWidth(column, size)

    def _geometry(self):
        if not hasattr(self, 'frozen'):
            return
        width = sum(self.columnWidth(c) for c in range(min(6, self.model().columnCount())))
        self.frozen.setGeometry(self.viewport().x(), self.frameWidth(),
                                min(width, self.viewport().width()),
                                self.viewport().height() + self.horizontalHeader().height())
        self.frozen.raise_()

    def resizeEvent(self, event):
        super().resizeEvent(event)
        self._geometry()


class FullSignalTable(QWidget):
    def __init__(self, parent=None):
        super().__init__(parent)
        self._pending = self._path = None
        self._workers, self._databases = [], set()
        self._load_generation = self._search_generation = 0
        self._closing = False
        self.model = SnapshotModel(self)
        layout = QVBoxLayout(self)
        controls = QHBoxLayout()
        self.open_button = QPushButton('打开 CSV')
        self.open_button.clicked.connect(self._open)
        self.search = QLineEdit()
        self.search.setPlaceholderText('搜索前六列 Digit 配置（不区分大小写）')
        self.mode = QComboBox()
        self.mode.addItems(['模糊匹配（包含）', '完全匹配（整格）'])
        controls.addWidget(self.open_button)
        controls.addWidget(self.search, 1)
        controls.addWidget(self.mode)
        layout.addLayout(controls)
        filter_controls = QHBoxLayout()
        self.add_filter_button = QPushButton('添加筛选')
        self.clear_filters_button = QPushButton('清空筛选')
        self.add_filter_button.clicked.connect(self.add_filter)
        self.clear_filters_button.clicked.connect(self.clear_filters)
        filter_controls.addWidget(self.add_filter_button)
        filter_controls.addWidget(self.clear_filters_button)
        filter_controls.addWidget(QLabel('条件之间同时满足；每条可填多个值，用 | 分隔，任一值匹配即可。'), 1)
        layout.addLayout(filter_controls)
        self.filter_layout = QVBoxLayout()
        self.filter_rows = []
        layout.addLayout(self.filter_layout)
        layout.addWidget(QLabel('搜索范围：前六列信号配置；JSON 来源缺失的配置字段留空。时间列显示原始 0/1。'))
        self.table = FrozenSignalView(self.model)
        self.table.setToolTip('按住 Shift 滚动鼠标滚轮可左右移动时间列；前六列固定。')
        self.table.setWordWrap(False)
        self.table.horizontalHeader().setSectionResizeMode(QHeaderView.Interactive)
        self.table.horizontalHeader().setDefaultSectionSize(190)
        self.table.verticalHeader().setDefaultSectionSize(26)
        layout.addWidget(self.table, 1)
        footer = QHBoxLayout()
        self.previous = QPushButton('上一页')
        self.next = QPushButton('下一页')
        self.status = QLabel('尚未加载全量信号结果')
        footer.addWidget(self.previous)
        footer.addWidget(self.next)
        footer.addWidget(self.status, 1)
        layout.addLayout(footer)
        self.previous.clicked.connect(lambda: self._page(-1))
        self.next.clicked.connect(lambda: self._page(1))
        self.timer = QTimer(self)
        self.timer.setSingleShot(True)
        self.timer.setInterval(250)
        self.timer.timeout.connect(self._search)
        self.search.textChanged.connect(self._schedule_search)
        self.mode.currentIndexChanged.connect(self._schedule_search)
        self._update_status()

    def _open(self):
        path, _ = QFileDialog.getOpenFileName(self, '打开全量信号结果', '', 'CSV 文件 (*.csv)')
        if path:
            self.load_csv(path)

    def add_filter(self):
        row = QWidget(self)
        line = QHBoxLayout(row)
        line.setContentsMargins(0, 0, 0, 0)
        column = QComboBox()
        column.addItems(self.model.headers or ['index', 'name', 'ad', 'point_type', 'inverted', 'unit'])
        column.setCurrentIndex(1)
        mode = QComboBox()
        mode.addItems(['完全匹配', '模糊匹配'])
        values = QLineEdit()
        values.setPlaceholderText('多个值示例：D1-A | D1-B；筛选时间列可填 0 或 1')
        remove = QPushButton('删除')
        for widget in (column, mode, values, remove):
            line.addWidget(widget, 1 if widget is values else 0)
        entry = (row, column, mode, values)
        self.filter_rows.append(entry)
        self.filter_layout.addWidget(row)
        column.currentIndexChanged.connect(self._schedule_search)
        mode.currentIndexChanged.connect(self._schedule_search)
        values.textChanged.connect(self._schedule_search)
        remove.clicked.connect(lambda: self._remove_filter(entry))

    def _remove_filter(self, entry):
        self.filter_rows.remove(entry)
        entry[0].deleteLater()
        self._schedule_search()

    def clear_filters(self):
        for entry in list(self.filter_rows):
            self._remove_filter(entry)

    def _active_filters(self):
        return [(column.currentIndex(), tuple(value.strip().casefold() for value in values.text().split('|')
                                             if value.strip()), mode.currentIndex() == 0)
                for _, column, mode, values in self.filter_rows if values.text().strip()]

    def _reset_source(self):
        self.clear_filters()
        self._load_generation += 1
        self._search_generation += 1
        self.timer.stop()
        for worker in self._workers:
            worker.requestInterruption()
        self._path = None
        self.model.clear()
        self._update_status()
        self._cleanup_databases()

    def defer_csv(self, path):
        self._reset_source()
        self.status.setText('切换至本页后加载全量信号结果')
        self._pending = str(path) if path else None

    def load_pending_csv(self):
        if self._pending:
            path, self._pending = self._pending, None
            self.load_csv(path)

    def _start(self, worker):
        self._workers.append(worker)
        worker.finished.connect(self._retire)
        worker.start()

    def _retire(self):
        worker = self.sender()
        if worker in self._workers:
            self._workers.remove(worker)
        worker.deleteLater()
        self._cleanup_databases()

    def _cleanup_databases(self):
        if self._workers:
            return
        for path in list(self._databases):
            if path != self._path:
                Path(path).unlink(missing_ok=True)
                self._databases.discard(path)

    def load_csv(self, path):
        self._reset_source()
        generation = self._load_generation
        if not Path(path).is_file():
            self.status.setText('尚未生成全量信号结果文件，请重新运行分析，或点击“打开 CSV”选择已有结果。')
            return
        self.status.setText('正在后台加载 CSV…')
        worker = CsvWorker(path)
        worker.ready.connect(lambda result: self._loaded(generation, result))
        worker.failed.connect(lambda error: self._error(generation, error))
        self._start(worker)

    def _loaded(self, generation, result):
        path, headers, total = result
        self._databases.add(path)
        if generation != self._load_generation or self._closing:
            Path(path).unlink(missing_ok=True)
            return
        self._path = path
        self.model.set_source(path, headers, total)
        for _, column, _, _ in self.filter_rows:
            column.clear()
            column.addItems(headers)
        for column, width in enumerate([70, 170, 70, 85, 75, 65]):
            self.table.setColumnWidth(column, width)
        self._search()

    def _error(self, generation, error):
        if generation == self._load_generation and not self._closing:
            self.status.setText('加载失败：' + error)

    def _schedule_search(self, *_):
        self._search_generation += 1
        for worker in self._workers:
            if isinstance(worker, SearchWorker):
                worker.requestInterruption()
        self.timer.start()

    def _search(self):
        if not self._path or self._closing:
            return
        self._search_generation += 1
        generation = self._search_generation
        query = self.search.text().strip()
        filters = [item for item in self._active_filters() if item[1]]
        if not query and not filters:
            self.model.matches = None
            self.model.set_page(0)
            self._update_status()
            return
        worker = SearchWorker(self._path, query, self.mode.currentIndex() == 1, filters)
        worker.ready.connect(lambda matches: self._searched(generation, matches))
        worker.failed.connect(lambda error: self._search_error(generation, error))
        self.status.setText('正在后台搜索…')
        self._start(worker)

    def _search_error(self, generation, error):
        if generation == self._search_generation and not self._closing:
            self.status.setText('搜索失败：' + error)

    def _searched(self, generation, matches):
        if generation == self._search_generation and not self._closing:
            self.model.matches = matches
            self.model.set_page(0)
            self._update_status()

    def _page(self, delta):
        self.model.set_page(self.model.page + delta)
        self._update_status()

    def _update_status(self):
        count = self.model.result_count
        pages = max(1, (count + self.model.PAGE_SIZE - 1) // self.model.PAGE_SIZE)
        self.previous.setEnabled(self.model.page > 0)
        self.next.setEnabled(self.model.page + 1 < pages)
        self.status.setText(f'全量包 {max(0, len(self.model.headers) - 6)} 个 · 匹配 {count:,} / 全部 {self.model.total:,} 行 · 第 {self.model.page + 1}/{pages} 页 · 每页 200 行')

    def shutdown(self):
        """Call from the containing window's closeEvent before Qt destroys children."""
        if self._closing:
            return
        self._closing = True
        self.timer.stop()
        for worker in self._workers:
            worker.requestInterruption()
        for worker in self._workers:
            worker.wait()
            if isinstance(worker, CsvWorker) and worker.output_path:
                self._databases.add(worker.output_path)
        self.model.close()
        for path in self._databases:
            Path(path).unlink(missing_ok=True)

    def closeEvent(self, event):
        self.shutdown()
        super().closeEvent(event)
