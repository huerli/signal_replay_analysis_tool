"""Integration checks for asynchronous CSV snapshots and bounded table pages."""
import csv
import os
import tempfile
import time
import unittest
from pathlib import Path

os.environ.setdefault('QT_QPA_PLATFORM', 'offscreen')
from PySide6.QtWidgets import QApplication
from PySide6.QtCore import QPoint, QPointF, Qt
from PySide6.QtGui import QWheelEvent
from shiboken6 import delete
from full_signal_table import FullSignalTable


class FullSignalTableTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def wait_for(self, predicate):
        deadline = time.monotonic() + 10
        while not predicate():
            self.app.processEvents()
            if time.monotonic() > deadline:
                self.fail('background operation did not finish')
            time.sleep(.005)

    def create_csv(self, directory, rows=1100, columns=38):
        path = Path(directory) / 'snapshots.csv'
        with path.open('w', newline='', encoding='utf-8-sig') as target:
            writer = csv.writer(target)
            writer.writerow(['index', 'name', 'ad', 'point_type', 'inverted', 'unit'] + [f'T{i}' for i in range(columns)])
            for i in range(rows):
                writer.writerow([i, f'Device-{i}', i, 16, 0, 1] + [i % 2] * columns)
        return path

    def test_multiple_filter_values_columns_and_search_combine(self):
        with tempfile.TemporaryDirectory() as directory:
            panel = FullSignalTable()
            try:
                panel.load_csv(self.create_csv(directory))
                self.wait_for(lambda: panel.model.total == 1100)
                panel.add_filter()
                _, column, mode, values = panel.filter_rows[0]
                values.setText('Device-1099 | Device-1098 | Device-10')
                self.wait_for(lambda: panel.model.result_count == 3)
                panel.add_filter()
                _, column, mode, values = panel.filter_rows[1]
                column.setCurrentIndex(6)
                values.setText('1')
                self.wait_for(lambda: panel.model.result_count == 1)
                self.assertEqual(panel.model.data(panel.model.index(0, 1)), 'Device-1099')
                panel.search.setText('Device-10')
                self.wait_for(lambda: panel.model.result_count == 1 and not panel._workers)
                panel.search.setText('Device-1098')
                self.wait_for(lambda: panel.model.result_count == 0)
                panel.search.clear()
                panel.clear_filters()
                self.wait_for(lambda: panel.model.result_count == 1100)
            finally:
                panel.shutdown()
                delete(panel)

    def test_search_beyond_page_exact_fuzzy_and_time_scope(self):
        with tempfile.TemporaryDirectory() as directory:
            panel = FullSignalTable()
            try:
                panel.defer_csv(self.create_csv(directory))
                self.assertEqual(panel.model.rowCount(), 0)
                panel.load_pending_csv()
                self.wait_for(lambda: panel.model.total == 1100)
                self.assertEqual(panel.model.rowCount(), 200)
                panel.resize(1000, 600)
                panel.show()
                self.app.processEvents()
                frozen = panel.table.frozen
                initial = frozen.columnViewportPosition(1)
                panel.table.horizontalScrollBar().setValue(panel.table.horizontalScrollBar().maximum())
                self.app.processEvents()
                self.assertEqual(frozen.columnViewportPosition(1), initial)
                self.assertEqual(frozen.horizontalScrollBar().value(), 0)
                self.assertTrue(all(not frozen.isColumnHidden(c) for c in range(6)))
                self.assertTrue(frozen.isColumnHidden(6))
                bar = panel.table.horizontalScrollBar()
                bar.setValue(0)
                for viewport in (panel.table.viewport(), frozen.viewport()):
                    before = bar.value()
                    vertical = panel.table.verticalScrollBar().value()
                    wheel = QWheelEvent(QPointF(20, 20), QPointF(20, 20),
                                        QPoint(), QPoint(0, -120), Qt.NoButton,
                                        Qt.ShiftModifier, Qt.NoScrollPhase, False)
                    self.app.sendEvent(viewport, wheel)
                    self.assertGreater(bar.value(), before)
                    self.assertEqual(bar.value() - before, 40)
                    self.assertEqual(panel.table.verticalScrollBar().value(), vertical)
                panel.table.verticalScrollBar().setValue(100)
                self.assertEqual(frozen.verticalScrollBar().value(), panel.table.verticalScrollBar().value())
                frozen.setColumnWidth(1, 210)
                self.assertEqual(panel.table.columnWidth(1), 210)
                panel.search.setText('DEVICE-1099')
                self.wait_for(lambda: panel.model.result_count == 1)
                self.assertEqual(panel.model.data(panel.model.index(0, 1)), 'Device-1099')
                panel.search.setText('Device-10')
                self.wait_for(lambda: panel.model.result_count == 111)
                panel.mode.setCurrentIndex(1)
                self.wait_for(lambda: panel.model.result_count == 1)
                panel.search.setText('T37')
                self.wait_for(lambda: panel.model.result_count == 0)
                panel.search.clear()
                self.wait_for(lambda: panel.model.result_count == 1100)
                panel._page(5)
                self.assertEqual(panel.model.rowCount(), 100)
                self.assertEqual(panel.model.data(panel.model.index(99, 1)), 'Device-1099')
            finally:
                panel.shutdown()
                delete(panel)

    def test_missing_file_and_no_full_packets_have_explicit_states(self):
        with tempfile.TemporaryDirectory() as directory:
            panel = FullSignalTable()
            try:
                panel.load_csv(Path(directory) / 'missing.csv')
                self.assertIn('尚未生成', panel.status.text())
                self.assertNotIn('Errno', panel.status.text())
                panel.load_csv(self.create_csv(directory, rows=3, columns=0))
                self.wait_for(lambda: panel.model.total == 3)
                self.assertEqual(panel.model.columnCount(), 6)
                self.assertIn('全量包 0 个', panel.status.text())
            finally:
                panel.shutdown()
                delete(panel)

    def test_defer_clears_old_source_and_shutdown_cancels_load(self):
        with tempfile.TemporaryDirectory() as directory:
            panel = FullSignalTable()
            path = self.create_csv(directory, 5000, 100)
            panel.load_csv(path)
            self.wait_for(lambda: panel.model.total == 5000)
            db = panel._path
            panel.defer_csv(path)
            self.assertEqual(panel.model.total, 0)
            self.assertFalse(panel.next.isEnabled())
            panel.load_pending_csv()
            workers = list(panel._workers)
            panel.shutdown()
            self.assertTrue(all(not worker.isRunning() for worker in workers))
            self.assertFalse(Path(db).exists())
            self.app.processEvents()
            delete(panel)


if __name__ == '__main__':
    unittest.main()
