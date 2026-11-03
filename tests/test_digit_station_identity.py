import argparse
import csv
import json
import sqlite3
import tempfile
import unittest
from pathlib import Path

from signal_route_extractor import analyze


class DigitStationIdentityTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        station = self.root / "榆社西"
        station.mkdir()
        self.digit = station / "榆社西Digit.ini"
        self.digit.write_text("[开关量]\n1=S-H,0,0,1,271\n2=S-L,1,0,1,271\n", encoding="utf-8")
        (station / "榆社西CONDLL.ini").write_text(
            "[概述]\n站名=YSX\n[信号机]\n1=0,S,S-H;0;0,S-L;0;1\n", encoding="utf-8")
        self.map = self.root / "1626435.map"
        with sqlite3.connect(self.map) as conn:
            conn.execute("CREATE TABLE t_station (code TEXT,name TEXT)")
            conn.execute("INSERT INTO t_station VALUES ('162643500','榆社西')")
            for table in ("signal", "switch", "track_circuit"):
                conn.execute(f"CREATE TABLE t_{table}_comm (code TEXT,name TEXT,stcode TEXT)")
            conn.execute("INSERT INTO t_signal_comm VALUES ('162643500s','S','162643500')")
        self.log = self.root / "record.log"
        self.args = argparse.Namespace(raw_signal_config=str(self.digit), logs=[str(self.log)],
                                       signal_source="record", raw_signal_full_only=False,
                                       map=str(self.map), station_code=["1626435"],
                                       output_dir=str(self.root / "out"),
                                       mapcode_dir=str(self.root / "mapcode"))

    def test_other_station_full_snapshot_cannot_overwrite_state(self):
        self.log.write_text(
            "2026-10-29 11:35:00.000 收到监测互联互通全量数据包:YSX,time:1793244900,hex:01\n"
            "2026-10-29 11:35:01.000 收到监测互联互通全量数据包:TYD,time:1793244901,hex:02\n",
            encoding="utf-8")
        summary = analyze(self.args)
        self.assertEqual(summary["totals"]["frames"], 1)
        with (self.root / "out/frame_state_maps.csv").open(encoding="utf-8-sig") as handle:
            frames = list(csv.DictReader(handle))
        self.assertEqual(json.loads(frames[0]["signal_value_map"]), {"S": 1})
        with (self.root / "out/anomalies.csv").open(encoding="utf-8-sig") as handle:
            self.assertIn("源站TYD不符合配置YSX", " ".join(row["detail"] for row in csv.DictReader(handle)))

    def test_named_digit_cannot_silently_replay_against_another_station_map(self):
        with sqlite3.connect(self.map) as conn:
            conn.execute("UPDATE t_station SET name='忻州西'")
        self.log.write_text("", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Digit配置属于榆社西.*不匹配"):
            analyze(self.args)

    def test_log_without_matching_station_exports_mapping_without_frames(self):
        self.log.write_text(
            "2026-10-29 11:35:00.000 收到监测互联互通全量数据包:TYD,time:1793244900,hex:02\n",
            encoding="utf-8")
        summary = analyze(self.args)
        self.assertTrue(summary["mapping_only"])
        self.assertEqual(summary["totals"]["frames"], 0)
        self.assertTrue((self.root / "mapcode/code1626435.json").is_file())
        self.assertIn("源站TYD不符合配置YSX", (self.root / "out/anomalies.csv").read_text(encoding="utf-8-sig"))

    def test_no_logs_exports_mapping(self):
        self.args.logs = []
        summary = analyze(self.args)
        self.assertTrue(summary["mapping_only"])
        self.assertEqual(summary["totals"]["frames"], 0)
        self.assertTrue((self.root / "out/element_mapping.csv").is_file())
        self.assertTrue((self.root / "out/mapping_report.json").is_file())
        self.assertTrue((self.root / "mapcode/code1626435.json").is_file())

    def test_whole_pack_log_without_signals_exports_mapping(self):
        self.args.signal_source = "whole_pack_hex"
        self.log.write_text("普通运行日志，无信号报文\n", encoding="utf-8")
        summary = analyze(self.args)
        self.assertTrue(summary["mapping_only"])
        self.assertEqual(summary["totals"]["frames"], 0)
