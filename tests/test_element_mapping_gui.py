"""Mapping and audit tables keep filtering and device identity after sorting."""
import csv
import os
import tempfile
import unittest
from pathlib import Path

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
from PySide6.QtCore import Qt
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication

import signal_route_gui as gui


class ElementMappingGuiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)

    def csv_path(self, filename, rows):
        path = Path(self.directory.name) / filename
        fields = list(dict.fromkeys(field for row in rows for field in row))
        with path.open("w", newline="", encoding="utf-8-sig") as handle:
            writer = csv.DictWriter(handle, fieldnames=fields)
            writer.writeheader()
            writer.writerows(rows)
        return path

    def panel(self, name):
        panel = gui.ResultTable(name)
        self.addCleanup(panel.deleteLater)
        return panel

    @staticmethod
    def mapping(name, code, status, kind="signal"):
        return dict(element_type=kind, element_name=name, element_code=code,
                    mapping_status=status, primary_count="1",
                    primary_digit_names=name + "-H", primary_bit_positions="0",
                    mapping_note="核验 " + name)

    @staticmethod
    def visible_rows(panel):
        return [gui._resolve_row(panel.rows, panel.model, row)
                for row in range(panel.model.rowCount())]

    def test_mapping_status_filters_and_search(self):
        rows = [self.mapping("D1", "s1", "一致"),
                self.mapping("D2", "s2", "物理引用覆盖（有补充）"),
                self.mapping("D3", "s3", "未核验"),
                self.mapping("D4", "s4", "物理码位不一致"),
                self.mapping("D5", "s5", "未应用逻辑条件")]
        panel = self.panel("要素映射")
        panel.load_csv(self.csv_path("mapping.csv", rows))
        self.assertEqual(panel.model.rowCount(), 5)
        for status, expected in (("需核对", {"s4", "s5"}),
                                 ("一致", {"s1"}),
                                 ("物理引用覆盖（有补充）", {"s2"}),
                                 ("未核验", {"s3"}),
                                 ("全部状态", {"s1", "s2", "s3", "s4", "s5"})):
            with self.subTest(status=status):
                panel.kind_filter.setCurrentText(status)
                self.assertEqual({row["element_code"] for row in self.visible_rows(panel)}, expected)
        panel.kind_filter.setCurrentText("需核对")
        panel.search.setText("D5")
        self.assertEqual([row["element_code"] for row in self.visible_rows(panel)], ["s5"])
        panel.search.setText("D1")
        self.assertEqual(panel.model.rowCount(), 0)

    def test_sorted_name_click_emits_original_device_identity(self):
        rows = [self.mapping("Z9", "signal-z", "一致"),
                self.mapping("A1", "track-a", "未核验", "track")]
        panel = self.panel("要素映射")
        panel.load_csv(self.csv_path("mapping.csv", rows))
        received = []
        panel.deviceActivated.connect(received.append)
        panel.resize(1100, 600)
        panel.show()
        self.addCleanup(panel.close)
        name_col = panel.table_headers.index("element_name")
        panel.table.sortByColumn(name_col, Qt.SortOrder.AscendingOrder)
        self.app.processEvents()
        self.assertEqual(panel.model.index(0, name_col).data(), "A1")
        target = panel.model.index(0, name_col)
        QTest.mouseClick(panel.table.viewport(), Qt.MouseButton.LeftButton,
                         pos=panel.table.visualRect(target).center())
        self.assertEqual(received, [rows[1]])
        self.assertEqual(received[0]["element_type"], "track")
        self.assertEqual(received[0]["element_code"], "track-a")
        non_name = panel.model.index(0, panel.table_headers.index("mapping_status"))
        panel.table.clicked.emit(non_name)
        self.assertEqual(received, [rows[1]])

    def test_issue_category_filter_uses_category_and_combines_search(self):
        rows = [dict(category="AD不一致", detail="D1地址冲突", object_name="D1"),
                dict(category="缺少主映射", detail="D2未映射", object_name="D2"),
                dict(category="AD不一致", detail="D3地址冲突", object_name="D3")]
        panel = self.panel("异常检测")
        panel.load_csv(self.csv_path("issues.csv", rows))
        self.assertEqual({panel.kind_filter.itemText(i)
                          for i in range(panel.kind_filter.count())},
                         {"全部类别", "AD不一致", "缺少主映射"})
        panel.kind_filter.setCurrentText("AD不一致")
        self.assertEqual({row["object_name"] for row in self.visible_rows(panel)}, {"D1", "D3"})
        panel.search.setText("D3")
        self.assertEqual([row["object_name"] for row in self.visible_rows(panel)], ["D3"])
        panel.kind_filter.setCurrentText("缺少主映射")
        self.assertEqual(panel.model.rowCount(), 0)
        panel.search.clear()
        self.assertEqual(self.visible_rows(panel), [rows[1]])

    def test_defer_clears_stale_mapping_and_loads_only_when_requested(self):
        old = self.csv_path("old.csv", [self.mapping("D1", "old", "一致")])
        new_rows = [self.mapping("D2", "new", "未核验")]
        new = self.csv_path("new.csv", new_rows)
        panel = self.panel("要素映射")
        panel.load_csv(old)
        panel.table.selectRow(0)
        self.assertTrue(panel.copy_button.isEnabled())
        self.assertIn("D1", panel.detail.toPlainText())
        panel.defer_csv(new)
        self.assertEqual(panel.pending_csv_path, new)
        self.assertEqual(panel.rows, [])
        self.assertEqual(panel.headers, [])
        self.assertEqual(panel.table_headers, [])
        self.assertEqual(panel.proxy_rows, [])
        self.assertEqual(panel.loaded_count, 0)
        self.assertEqual(panel.model.rowCount(), 0)
        self.assertEqual(panel.detail.toPlainText(), "")
        self.assertFalse(panel.copy_button.isEnabled())
        self.assertTrue(panel.load_more_button.isHidden())
        self.assertIn("等待", panel.count_label.text())
        panel.load_pending_csv()
        self.assertIsNone(panel.pending_csv_path)
        self.assertEqual(self.visible_rows(panel), new_rows)


if __name__ == "__main__":
    unittest.main()
