"""Exclusive signal sources expose and validate only relevant input options."""
import json
import os
import sqlite3
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
from PySide6.QtCore import QSettings
from PySide6.QtWidgets import QApplication
import signal_route_gui as gui


class SignalSourceGuiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.windows = []
        self.addCleanup(self.close_windows)

    def close_windows(self):
        for window in self.windows:
            window.close()
            window.deleteLater()
        self.app.processEvents()

    def window(self, values=None, path=None):
        path = path or self.root / f"settings-{len(self.windows)}.ini"
        settings = QSettings(str(path), QSettings.Format.IniFormat)
        for key, value in (values or {}).items():
            settings.setValue(key, value)
        settings.sync()
        endpoints = [{"key": "local", "name": "Local test", "url": "http://127.0.0.1:9"}]
        with patch.object(gui, "QSettings", return_value=settings), \
                patch.object(gui, "load_history_signal_endpoints", return_value=endpoints):
            window = gui.MainWindow()
        self.windows.append(window)
        return window

    def test_collapsed_side_panel_drag_restores_full_width(self):
        window = self.window()
        window.show()
        self.app.processEvents()
        window.side_toggle_button.click()
        self.app.processEvents()
        self.assertEqual(window.main_splitter.sizes()[0], 0)
        self.assertEqual(window.side_toggle_button.text(), "展开")

        window.main_splitter.moveSplitter(170, 1)
        self.app.processEvents()
        self.assertEqual(window.main_splitter.sizes()[0], gui.SIDE_PANEL_WIDTH)
        self.assertEqual(window.side_panel.minimumWidth(), gui.SIDE_PANEL_WIDTH)
        self.assertEqual(window.side_toggle_button.text(), "收起")

        window.side_toggle_button.click()
        self.app.processEvents()
        self.assertEqual(window.main_splitter.sizes()[0], 0)
        window.side_toggle_button.click()
        self.app.processEvents()
        self.assertEqual(window.main_splitter.sizes()[0], gui.SIDE_PANEL_WIDTH)

    def select(self, window, source):
        if source in ("tdcs", "whole_pack_hex", "record"):
            window.log_format.setCurrentIndex(window.log_format.findData(source))
            window.signal_source_buttons["log_replay"].click()
        else:
            window.signal_source_buttons[source].click()
        self.app.processEvents()
        self.assertEqual(window._selected_signal_source(), source)

    def configure(self, window):
        log = self.root / "signals.log"
        log.write_text("", encoding="utf-8")
        config = self.root / "raw.json"
        config.write_text(json.dumps({"stationCode": "162644703", "stationName": "Test",
                                     "sourceStaCode": "TEST", "codeMapData": {}}), encoding="utf-8")
        window.log_path.edit.setText(str(log))
        window.raw_signal_config_path.edit.setText(str(config))
        window.map_path.edit.setText(str(self.root))
        window.output_path.edit.setText(str(self.root / "output"))
        window.station_code.setText("1626447")
        window.pg_password.setText("test-password")
        return self.root / "1626447.map"

    def test_merged_entry_detects_each_format_and_shows_matching_inputs(self):
        window = self.window()
        log = self.root / "replay.log"
        window.log_format.setCurrentIndex(0)
        window.signal_source_buttons["log_replay"].click()
        for source, line in (("tdcs", "2026 update cache. staCode: 162645600, signals:{}"),
                             ("whole_pack_hex", "2026 whole_pack_hex: 8f 00"),
                             ("record", "2026 收到监测互联互通全量数据包:TYD,time:1,hex:01")):
            log.write_text(line, encoding="utf-8")
            window.log_path.edit.setText("")
            window.log_path.edit.setText(str(log))
            self.app.processEvents()
            self.assertEqual(window._selected_signal_source(), source)
            self.assertEqual(window.raw_signal_config_path.isHidden(), source == "tdcs")
            self.assertEqual(window.offline_check.isHidden(), source != "tdcs")
            self.assertEqual(window.raw_signal_full_only_check.isHidden(), source != "whole_pack_hex")

    def test_auto_detection_setting_survives_restart(self):
        path = self.root / "auto.ini"
        window = self.window(path=path)
        log = self.root / "auto.log"
        log.write_text("whole_pack_hex: 8f 00", encoding="utf-8")
        window.log_path.edit.setText(str(log))
        window.signal_source_buttons["log_replay"].click()
        self.assertEqual(window._selected_signal_source(), "whole_pack_hex")
        window._save_settings()
        window.settings.sync()
        restored = self.window(path=path)
        self.assertTrue(restored.signal_source_buttons["log_replay"].isChecked())
        self.assertEqual(restored.log_format.currentData(), "auto")
        self.assertEqual(restored._selected_signal_source(), "whole_pack_hex")

    def test_unrecognized_logs_require_explicit_format(self):
        window = self.window()
        self.configure(window)
        window.signal_source_buttons["log_replay"].click()
        with self.assertRaisesRegex(ValueError, "未识别"):
            window._validate()
        self.assertTrue(window.raw_signal_config_path.isHidden())
        self.assertTrue(window.db_group.isHidden())

    def test_mixed_formats_are_rejected_instead_of_silently_dropped(self):
        log = self.root / "mixed.log"
        log.write_text("whole_pack_hex: 8f 00\nupdate cache. staCode: 162645600", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "多种格式"):
            gui.detect_replay_log_source([log])

    def test_default_and_repeated_click_keep_exactly_one_source_selected(self):
        window = self.window()
        self.assertEqual(window._selected_signal_source(), "signal_api")
        self.assertEqual(set(window.signal_source_buttons),
                         {"signal_api", "yd", "log_replay"})
        for source in window.signal_source_buttons:
            with self.subTest(source=source):
                self.select(window, source)
                self.select(window, source)
                self.assertEqual([key for key, button in window.signal_source_buttons.items()
                                  if button.isChecked()], [source])

    def test_digit_station_replaces_previous_station_when_local_map_is_available(self):
        window = self.window()
        self.select(window, "record")
        station = self.root / "榆社西"
        station.mkdir()
        digit = station / "榆社西Digit.ini"
        digit.write_text("[开关量]\n1=W1-L,0,0,1,271\n", encoding="utf-8")
        with sqlite3.connect(self.root / "1626435.map") as conn:
            conn.execute("CREATE TABLE t_station (code TEXT,name TEXT)")
            conn.execute("INSERT INTO t_station VALUES ('162643500','榆社西')")
        window.station_code.setText("1626238")
        window.raw_signal_config_path.edit.setText(str(digit))
        window.map_path.edit.setText(str(self.root))
        self.assertEqual(window.station_code.text(), "1626435")
        self.assertIn("榆社西", window.station_keyword.currentText())
        self.assertFalse(window.station_lookup_timer.isActive())

    def test_switching_sources_updates_fields_labels_and_capabilities(self):
        window = self.window()
        descriptions = {}
        for source in ("record", "yd", "signal_api", "whole_pack_hex", "tdcs"):
            with self.subTest(source=source):
                self.select(window, source)
                api = source == "signal_api"
                processed = source in {"yd", "tdcs"}
                raw = source in {"whole_pack_hex", "record"}
                self.assertEqual(window.signal_api_group.isHidden(), not api)
                self.assertEqual(window.log_path.isHidden(), api)
                self.assertEqual(window.log_path_label.isHidden(), api)
                self.assertEqual(window.raw_signal_config_path.isHidden(), not raw)
                self.assertEqual(window.raw_signal_full_only_check.isHidden(), source != "whole_pack_hex")
                self.assertEqual(window.offline_check.isHidden(), not processed)
                self.assertEqual(window.station_filter_check.isHidden(), not processed)
                descriptions[source] = window.source_capability.text().strip()
                self.assertTrue(descriptions[source])
        self.assertNotEqual(descriptions["record"], descriptions["whole_pack_hex"])

    def test_offline_cache_and_database_belong_to_processed_sources(self):
        window = self.window()
        for source in ("yd", "tdcs"):
            self.select(window, source)
            window.offline_check.setChecked(False)
            self.assertFalse(window.db_group.isHidden())
            self.assertTrue(window.cache_path.isHidden())
            window.offline_check.setChecked(True)
            self.assertTrue(window.db_group.isHidden())
            self.assertFalse(window.cache_path.isHidden())
            for other in ("signal_api", "whole_pack_hex", "record"):
                self.select(window, other)
                self.assertTrue(window.db_group.isHidden())
                self.assertTrue(window.cache_path.isHidden())

    def test_each_source_round_trips_through_settings(self):
        for source in ("signal_api", "yd", "tdcs", "whole_pack_hex", "record"):
            with self.subTest(source=source):
                path = self.root / f"{source}.ini"
                window = self.window(path=path)
                self.select(window, source)
                window._save_settings()
                window.settings.sync()
                self.assertEqual(window.settings.value("signal_source"),
                                 "log_replay" if source in ("tdcs", "whole_pack_hex", "record") else source)
                self.assertEqual(self.window(path=path)._selected_signal_source(), source)

    def test_legacy_settings_migrate_and_explicit_source_takes_priority(self):
        for values, expected in (
            ({}, "signal_api"),
            ({"use_signal_api": True, "use_raw_signal": False}, "signal_api"),
            ({"use_signal_api": False, "use_raw_signal": False}, "yd"),
            ({"use_signal_api": False, "use_raw_signal": True}, "whole_pack_hex"),
            ({"use_signal_api": True, "use_raw_signal": True}, "whole_pack_hex"),
            ({"signal_source": "tdcs", "use_signal_api": True, "use_raw_signal": True}, "tdcs"),
        ):
            with self.subTest(values=values):
                self.assertEqual(self.window(values)._selected_signal_source(), expected)

    def test_api_and_raw_validation_ignore_hidden_stale_cache_and_database(self):
        window = self.window()
        map_file = self.configure(window)
        window.offline_check.setChecked(True)
        window.cache_path.edit.setText(str(self.root / "missing-cache.json"))
        window.pg_port.setText("not-a-port")
        window.pg_password.clear()
        window.station_filter_check.setChecked(True)
        with patch.object(gui, "resolve_map_path", return_value=map_file):
            for source in ("signal_api", "whole_pack_hex", "record"):
                with self.subTest(source=source):
                    self.select(window, source)
                    window.raw_signal_full_only_check.setChecked(False)
                    args = window._validate()
                    self.assertEqual(args.signal_source, source)
                    self.assertIsNone(args.code_map_json)
                    self.assertFalse(args.filter_station_logs)
                    self.assertEqual(args.raw_signal_full_only, source == "record")
                    self.assertEqual(bool(args.signal_api_url), source == "signal_api")
            self.select(window, "whole_pack_hex")
            window.raw_signal_full_only_check.setChecked(True)
            self.assertTrue(window._validate().raw_signal_full_only)

    def test_processed_validation_requires_cache_and_forwards_source(self):
        window = self.window()
        map_file = self.configure(window)
        with patch.object(gui, "resolve_map_path", return_value=map_file):
            for source in ("yd", "tdcs"):
                with self.subTest(source=source):
                    self.select(window, source)
                    window.offline_check.setChecked(True)
                    window.cache_path.edit.setText(str(self.root / "missing.json"))
                    with self.assertRaisesRegex(ValueError, "code_map_cache"):
                        window._validate()
                    window.offline_check.setChecked(False)
                    args = window._validate()
                    self.assertEqual(args.signal_source, source)
                    self.assertTrue(args.filter_station_logs)
                    self.assertIsNone(args.raw_signal_config)
                    self.assertFalse(args.raw_signal_full_only)
                    self.assertFalse(args.signal_api_url)


if __name__ == "__main__":
    unittest.main()
