"""Typing searches without blocking editing or applying stale station results."""

import os
from pathlib import Path
import tempfile
import time
import unittest
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
from PySide6.QtCore import QObject, QSettings, Signal
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication
import signal_route_gui as gui


class LookupWorker(QObject):
    succeeded = Signal(object, str)
    failed = Signal(str)
    finished = Signal()
    started = []

    def __init__(self, keyword, parent=None):
        super().__init__(parent)
        self.keyword = keyword.casefold()
        self.interrupted = False

    def start(self):
        self.started.append(self)

    def requestInterruption(self):
        self.interrupted = True


class StationSearchTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        settings = QSettings(str(Path(self.directory.name) / "ui.ini"), QSettings.Format.IniFormat)
        with patch.object(gui, "QSettings", return_value=settings):
            self.window = gui.MainWindow()
        self.worker_patch = patch.object(gui, "StationLookupWorker", LookupWorker)
        self.worker_patch.start()
        self.addCleanup(self.worker_patch.stop)
        LookupWorker.started = []
        self.window.station_lookup_timer.setInterval(20)
        self.editor = self.window.station_keyword.lineEdit()
        self.addCleanup(self.cleanup_window)

    def cleanup_window(self):
        self.window.station_lookup_timer.stop()
        if self.window.station_lookup_worker is not None:
            self.window._station_lookup_closing = True
            self.window.station_lookup_worker.finished.emit()
        self.window.close()
        self.window.deleteLater()
        self.app.processEvents()

    def wait_for(self, predicate):
        deadline = time.monotonic() + 2
        while not predicate():
            self.app.processEvents()
            if time.monotonic() > deadline:
                self.fail("station search did not update")
            QTest.qWait(5)

    def results(self, name="太原东", code="162645600"):
        return [{"name": name, "code": code, "station_code": code[:7]}]

    def test_typing_debounces_and_keeps_the_edit_enabled(self):
        QTest.keyClicks(self.editor, "TYD")
        self.assertEqual(LookupWorker.started, [])
        self.wait_for(lambda: len(LookupWorker.started) == 1)
        self.assertEqual(LookupWorker.started[0].keyword, "tyd")
        self.assertTrue(self.window.station_keyword.isEnabled())
        self.assertEqual(self.editor.text(), "TYD")

    def test_older_response_is_ignored_and_latest_keyword_is_searched(self):
        QTest.keyClicks(self.editor, "TY")
        self.wait_for(lambda: len(LookupWorker.started) == 1)
        old = LookupWorker.started[0]
        QTest.keyClicks(self.editor, "D")
        self.window.lookup_station()  # Debounce expires while the old query runs.
        old.succeeded.emit(self.results("旧候选"), "")
        self.assertEqual(self.window.station_keyword.count(), 0)
        self.assertEqual(self.editor.text(), "TYD")
        old.finished.emit()
        self.assertEqual(len(LookupWorker.started), 2)
        latest = LookupWorker.started[1]
        self.assertEqual(latest.keyword, "tyd")
        latest.succeeded.emit(self.results(), "")
        latest.finished.emit()
        self.assertEqual(self.window.station_keyword.count(), 1)
        self.assertEqual(self.editor.text(), "TYD")
        self.assertEqual(self.window.station_code.text(), "")
        self.assertEqual(len(LookupWorker.started), 2)

    def test_selecting_a_candidate_sets_code_without_searching_its_display_text(self):
        QTest.keyClicks(self.editor, "TYD")
        self.wait_for(lambda: len(LookupWorker.started) == 1)
        worker = LookupWorker.started[0]
        worker.succeeded.emit(self.results(), "")
        self.window.station_keyword.setCurrentIndex(0)
        self.window.station_keyword.activated.emit(0)
        worker.finished.emit()
        self.window.lookup_station()  # Enter on the selected display is not a query.
        self.assertEqual(self.window.station_code.text(), "1626456")
        self.assertFalse(self.window.station_lookup_timer.isActive())
        self.assertEqual(len(LookupWorker.started), 1)

    def test_clearing_input_cancels_pending_lookup_and_hides_old_results(self):
        QTest.keyClicks(self.editor, "TYD")
        self.wait_for(lambda: len(LookupWorker.started) == 1)
        worker = LookupWorker.started[0]
        self.editor.selectAll()
        QTest.keyClick(self.editor, gui.Qt.Key.Key_Backspace)
        worker.succeeded.emit(self.results(), "")
        worker.finished.emit()
        self.assertEqual(self.editor.text(), "")
        self.assertEqual(self.window.station_keyword.count(), 0)
        self.assertFalse(self.window.station_lookup_timer.isActive())
        self.assertEqual(len(LookupWorker.started), 1)

    def test_completer_keyboard_selection_accepts_station_without_requery(self):
        self.window.show()
        self.editor.setFocus()
        self.app.processEvents()
        QTest.keyClicks(self.editor, "162")
        self.wait_for(lambda: len(LookupWorker.started) == 1)
        worker = LookupWorker.started[0]
        worker.succeeded.emit(self.results(), "")
        worker.finished.emit()
        self.app.processEvents()
        popup = self.window.station_keyword.completer().popup()
        self.assertTrue(popup.isVisible())
        self.assertTrue(self.editor.hasFocus())
        QTest.keyClick(popup, gui.Qt.Key.Key_Down)
        QTest.keyClick(popup, gui.Qt.Key.Key_Return)
        self.app.processEvents()
        self.assertEqual(self.window.station_code.text(), "1626456")
        self.assertEqual(len(LookupWorker.started), 1)
        self.assertFalse(self.window.station_lookup_timer.isActive())

    def test_failure_keeps_keyword_and_shows_inline_feedback(self):
        QTest.keyClicks(self.editor, "TYD")
        self.wait_for(lambda: len(LookupWorker.started) == 1)
        worker = LookupWorker.started[0]
        with patch.object(gui.QMessageBox, "warning") as warning:
            worker.failed.emit("连接超时")
            worker.finished.emit()
        warning.assert_not_called()
        self.assertTrue(self.editor.isEnabled())
        self.assertEqual(self.editor.text(), "TYD")
        self.assertIn("连接超时", self.window.station_keyword.toolTip())
        self.assertIn("连接超时", self.window.stage_label.text())

    def test_enter_searches_immediately_without_a_second_debounce_request(self):
        QTest.keyClicks(self.editor, "TYD")
        QTest.keyClick(self.editor, gui.Qt.Key.Key_Return)
        self.assertEqual(len(LookupWorker.started), 1)
        self.assertFalse(self.window.station_lookup_timer.isActive())

    def test_close_defers_destruction_until_the_lookup_finishes(self):
        QTest.keyClicks(self.editor, "TYD")
        self.window.lookup_station()
        worker = LookupWorker.started[0]
        self.window.close()
        self.assertTrue(worker.interrupted)
        self.assertTrue(self.window._station_lookup_closing)
        worker.succeeded.emit(self.results(), "")
        worker.finished.emit()
        self.assertIsNone(self.window.station_lookup_worker)
        self.assertEqual(self.window.station_keyword.count(), 0)


if __name__ == "__main__":
    unittest.main()
