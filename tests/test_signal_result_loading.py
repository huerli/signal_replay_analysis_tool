"""Result loading must keep bulk parsing off the UI thread and bound Qt items."""
import csv
import os
import tempfile
import unittest
from argparse import Namespace
from pathlib import Path
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
from PySide6.QtWidgets import QApplication
import signal_route_gui as gui


class ResultLoadingTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def test_element_search_pages_and_searches_beyond_first_page(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "elements.csv"
            with path.open("w", newline="", encoding="utf-8") as fh:
                writer = csv.DictWriter(fh, fieldnames=["route_id", "element_name", "element_code"])
                writer.writeheader()
                writer.writerows({"route_id": str(i), "element_name": f"device-{i}", "element_code": str(i)}
                                 for i in range(gui.RESULT_TABLE_PAGE_SIZE + 7))
            panel = gui.ElementSearchPanel()
            panel.defer_csv(path)
            self.assertEqual(panel.model.rowCount(), 0)
            self.assertEqual(panel.rows, [])
            panel.load_pending_csv()
            self.assertEqual(panel.model.rowCount(), gui.RESULT_TABLE_PAGE_SIZE)
            panel.load_more()
            self.assertEqual(panel.model.rowCount(), gui.RESULT_TABLE_PAGE_SIZE + 7)
            panel.keyword.setText(f"device-{gui.RESULT_TABLE_PAGE_SIZE + 6}")
            self.assertEqual(panel.model.rowCount(), 1)
            self.assertEqual(gui._resolve_row(panel.rows, panel.model, 0)["route_id"],
                             str(gui.RESULT_TABLE_PAGE_SIZE + 6))
            panel.deleteLater()

    def test_worker_prepares_snapshots_before_emitting_success(self):
        worker = gui.AnalysisWorker(Namespace(map="station.map"), "/tmp/results")
        received = []
        worker.succeeded.connect(lambda *args: received.append(args))
        summary = {"stations": {"113005901": {}}}
        snapshots = ({"1130059": {}}, set())
        with patch.object(gui, "analyze", return_value=summary), \
                patch.object(gui, "load_station_features", return_value=("station", {})), \
                patch.object(gui, "prepare_frame_state_maps", return_value=snapshots) as prepare:
            worker.run()
        prepare.assert_called_once_with(Path("/tmp/results/frame_state_maps.csv"), {})
        self.assertEqual(received, [(summary, "/tmp/results", {"frame_state_maps": snapshots})])


if __name__ == "__main__":
    unittest.main()
