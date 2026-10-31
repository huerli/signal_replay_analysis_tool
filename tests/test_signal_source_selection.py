"""An explicit replay source excludes all other supported log formats."""
import csv
import json
from pathlib import Path
import sqlite3
import struct
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import signal_route_extractor as extractor
from raw_signal_decode import build_data
from tyd_digit_parser import load_messages


STATION = "162645600"
EPOCH = 1793203261


def record_line():
    return f"2026-10-29 00:01:01.000 收到监测互联互通全量数据包:TYD,time:{EPOCH},hex:01"


def whole_line(kind=0x80):
    payload = b"\x00" if kind == 0x80 else struct.pack("<H", 0x8000)
    raw = (b"\x8fJCSTYD\x00\x00\xe0\x17" + bytes([kind])
           + struct.pack("<HI", 8 if kind == 0x80 else 1, EPOCH)
           + payload + struct.pack("<I", 1) + b"\xff")
    return "2026-10-29 00:01:00.000 whole_pack_hex:" + raw.hex(" ")


def yd_line(station=STATION, valid=True):
    raw = "fd fd fd 7d aa 00 bb 00 cc 00 00 00 7e" if valid else "00"
    return f"2026-10-29 00:00:00.000 replayYDSignal stationCode: {station}, hex: {raw}"


def tdcs_line(station=STATION):
    return (f"2026-10-29 00:00:01.000 update cache. staCode: {station}, "
            "lightValueMap: {}, switchValueMap: {}, railValueMap: {}")


def read_frames(output):
    with (output / "frame_state_maps.csv").open(encoding="utf-8-sig", newline="") as source:
        return list(csv.DictReader(source))


class SourceSelectionTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.log = self.root / "mixed.log"
        self.log.write_text("\n".join([yd_line(), tdcs_line(), whole_line(), record_line()]), encoding="utf-8")
        self.config = self.root / "station.json"
        self.config.write_text(json.dumps({
            "stationName": "测试站", "stationCode": STATION, "sourceStaCode": "TYD",
            "codeMapData": {"lightList": ["S0,4,S0-H;1;0;0"],
                            "switchList": [], "railwayList": [], "logicList": []},
        }), encoding="utf-8")

    def args(self, source, log=None, station=STATION):
        return extractor.build_parser().parse_args([
            "--map", str(self.root / "station.map"), "--log", str(log or self.log),
            "--station-code", station, "--output-dir", str(self.root / source),
            "--mapcode-dir", str(self.root / "mapcode"),
            "--code-map-json", "unused.json", "--signal-source", source,
        ])

    def ordinary_analyze(self, args):
        topology = SimpleNamespace(station_name="测试站", signals_by_name={}, switch_code_by_name={},
                                   switch_name_by_code={}, edges=[])
        with (patch.object(extractor, "load_code_maps_from_json", return_value={STATION: {2: [], 3: [], 12: []}}),
              patch.object(extractor, "open_map", return_value=SimpleNamespace(close=lambda: None)),
              patch.object(extractor, "StationTopology", return_value=topology)):
            return extractor.analyze(args)

    def test_ordinary_selection_reaches_replay_as_only_selected_source(self):
        for source in ("yd", "tdcs", "auto"):
            with self.subTest(source=source):
                args = self.args(source)
                args.raw_signal_config = "/stale/raw.json" if source != "auto" else None
                report = self.ordinary_analyze(args)
                frames = read_frames(Path(args.output_dir))
                expected = ["yd", "tdcs"] if source == "auto" else [source]
                self.assertEqual([frame["source_kind"] for frame in frames], expected)
                self.assertEqual(report["totals"]["frames"], len(expected))

    def test_discovery_and_station_prefilter_exclude_other_source(self):
        self.log.write_text(yd_line("123456701") + "\n" + tdcs_line(), encoding="utf-8")
        self.assertEqual(extractor.discover_station_codes([self.log], "utf-8", signal_source="tdcs"), [STATION])
        self.assertEqual(extractor.discover_station_codes([self.log], "utf-8", signal_source="yd"), ["123456701"])
        filtered, counts = extractor.filter_log_paths_for_station(
            [self.log], "utf-8", "1626456", self.root / "filtered", "yd")
        self.assertEqual(sum(counts.values()), 0)
        self.assertEqual(filtered[0].read_text(), "")

    def test_wrong_ordinary_source_and_invalid_frame_fail_clearly(self):
        for lines, source, station in ((tdcs_line(), "yd", STATION),
                                       (yd_line(), "tdcs", "1626456"),
                                       (yd_line(valid=False), "yd", STATION)):
            self.log.write_text(lines, encoding="utf-8")
            with self.subTest(source=source, station=station), self.assertRaisesRegex(ValueError, "未发现.*" + source):
                self.ordinary_analyze(self.args(source, station=station))

    def test_wrong_source_fails_before_loading_station_configuration(self):
        self.log.write_text(tdcs_line(), encoding="utf-8")
        with patch.object(extractor, "load_code_maps_from_json", side_effect=AssertionError("unexpected configuration access")):
            with self.assertRaisesRegex(ValueError, "未发现.*yd"):
                extractor.analyze(self.args("yd"))

    def test_json_and_digit_loaders_filter_before_decoding(self):
        for source, bit in (("whole_pack_hex", 0), ("record", 1)):
            with self.subTest(source=source):
                raw = build_data(self.log, self.config, source_format=source)
                self.assertEqual([frame["sourceFormat"] for frame in raw["frames"]], [source])
                self.assertEqual(raw["frames"][0]["states"][0]["bits"], [bit])
                self.assertEqual(raw["summary"]["rawRecords"], 1)
                packets, invalid = load_messages(self.log, source_format=source)
                self.assertEqual([packet.source_format for packet in packets], [source])
                self.assertEqual(invalid, [])
                args = self.args(source)
                args.raw_signal_config = str(self.config)
                with patch("map_digit_relation.load_map_devices", return_value=[]):
                    report = extractor.analyze(args)
                self.assertEqual(report["totals"]["frames"], 1)
                self.assertEqual(json.loads(read_frames(Path(args.output_dir))[0]["signal_value_map"]), {"S0": 1 if bit else 4})

    def test_digit_analyze_threads_source_to_replay(self):
        digit = self.root / "Digit.ini"
        digit.write_text("[开关量]\n总路数=1\n1=S0-H,0,1,0,1,\n", encoding="utf-8")
        map_path = self.root / "station.map"
        with sqlite3.connect(map_path) as conn:
            conn.execute("CREATE TABLE t_station (code TEXT, name TEXT)")
            conn.execute("INSERT INTO t_station VALUES (?,?)", (STATION, "测试站"))
            for table in ("signal", "switch", "track_circuit"):
                conn.execute(f"CREATE TABLE t_{table}_comm (code TEXT,name TEXT,stcode TEXT)")
            conn.execute("INSERT INTO t_signal_comm VALUES (?,?,?)", (STATION + "S0", "S0", STATION))
        for source, bit in (("whole_pack_hex", 0), ("record", 1)):
            with self.subTest(source=source):
                args = self.args(source, station="1626456")
                args.raw_signal_config = str(digit)
                extractor.analyze(args)
                frames = read_frames(Path(args.output_dir))
                self.assertEqual(len(frames), 1)
                self.assertEqual(json.loads(frames[0]["signal_value_map"]), {"S0": 1 if bit else -1})

    def test_wrong_raw_format_or_invalid_matching_packets_fail(self):
        for selected, lines in (("record", whole_line()), ("whole_pack_hex", record_line()),
                                ("record", record_line().replace("hex:01", "hex:GG")),
                                ("whole_pack_hex", "whole_pack_hex:00")):
            self.log.write_text(lines, encoding="utf-8")
            for loader in (lambda: build_data(self.log, self.config, source_format=selected),
                           lambda: load_messages(self.log, source_format=selected)):
                with self.subTest(source=selected, lines=lines), self.assertRaisesRegex(ValueError, "未发现.*" + selected):
                    loader()

    def test_full_only_valid_changes_preserve_zero_frame_success(self):
        self.log.write_text(whole_line(0x81), encoding="utf-8")
        raw = build_data(self.log, self.config, source_format="whole_pack_hex", full_only=True)
        self.assertEqual(raw["frames"], [])
        self.assertEqual(len(raw["change_events"]), 1)

    def test_api_generated_tdcs_overrides_local_selector_and_stale_raw_config(self):
        for source in ("yd", "whole_pack_hex", "record"):
            with self.subTest(source=source):
                args = self.args(source, station="1626456")
                args.signal_api_url = "http://example.invalid"
                args.signal_api_start_ts = EPOCH
                args.signal_api_end_ts = EPOCH + 10
                args.raw_signal_config = "/stale/raw.json"
                with patch.object(extractor, "fetch_history_signal_data", return_value=([
                    {"staCode": STATION, "time": EPOCH},
                ], {})):
                    report = self.ordinary_analyze(args)
                self.assertEqual(report["totals"]["frames"], 1)
                self.assertEqual(read_frames(Path(args.output_dir))[0]["source_kind"], "tdcs")

    def test_parser_default_remains_auto(self):
        self.assertEqual(extractor.build_parser().parse_args(["--map", "test.map"]).signal_source, "auto")

    def test_gui_signal_api_selector_reaches_fetch(self):
        args = self.args("auto", station="1626456")
        args.signal_source = "signal_api"
        args.signal_api_url = "http://example.invalid"
        args.signal_api_start_ts = EPOCH
        args.signal_api_end_ts = EPOCH + 10
        args.raw_signal_config = "/stale/raw.json"
        with patch.object(extractor, "fetch_history_signal_data", return_value=([
            {"staCode": STATION, "time": EPOCH},
        ], {})) as fetch:
            report = self.ordinary_analyze(args)
        fetch.assert_called_once()
        self.assertEqual(report["totals"]["frames"], 1)
        self.assertEqual(read_frames(Path(args.output_dir))[0]["source_kind"], "tdcs")

    def test_gui_signal_api_selector_requires_url(self):
        args = self.args("auto")
        args.signal_source = "signal_api"
        with self.assertRaisesRegex(ValueError, "接口模式必须提供接口地址"):
            extractor.analyze(args)


if __name__ == "__main__":
    unittest.main()
