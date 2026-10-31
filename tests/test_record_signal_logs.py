"""Record-only interconnection logs retain snapshot data without a CL01 envelope."""

import csv
import argparse
from datetime import datetime
import json
from pathlib import Path
import struct
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from raw_signal_decode import build_data, export_full_signal_matrix
from tyd_digit_parser import (
    DigitPoint, LOCAL_ZONE, build_result, decode_packet, load_messages,
    packet_full_bits, write_full_signal_matrix,
)


EPOCH = 1793203261


def record_line(payload, epoch=EPOCH, source="TYD", log_time="2026-10-29 00:00:20.285"):
    prefix = f"[1] {log_time} WARN " if log_time else "WARN "
    return (
        f"{prefix}收到监测互联互通全量数据包:{source},"
        f"time:{epoch},hex:{payload.hex(' ')}"
    )


def cl01_line(kind, payload, count, sequence, epoch):
    raw = (
        b"\x8fJCSTYD\x00\x00\xe0\x17" + bytes([kind])
        + struct.pack("<HI", count, epoch) + payload
        + struct.pack("<I", sequence) + b"\xff"
    )
    return f"whole_pack_hex:{raw.hex(' ')}"


def map_config():
    return {
        "stationName": "测试站", "stationCode": "162645600", "sourceStaCode": "TYD",
        "codeMapData": {
            "lightList": ["S0,4,S0-H;1;0;0", "S8,4,S8-H;1;0;8"],
            "switchList": [], "railwayList": [], "logicList": [],
        },
    }


class JsonRecordLogTests(unittest.TestCase):
    def replay(self, lines):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / "map.json"
            config.write_text(json.dumps(map_config()), encoding="utf-8")
            log = root / "record.log"
            log.write_text("\n".join(lines), encoding="utf-8")
            return build_data(log, config)

    def test_record_metadata_and_ff_are_payload(self):
        data = self.replay([record_line(b"\x81\xff")])
        self.assertEqual(len(data["frames"]), 1)
        frame = data["frames"][0]
        self.assertEqual(frame["kind"], "full")
        self.assertEqual(frame["sourceFormat"], "record")
        self.assertEqual(frame["countSource"], "record_bytes")
        self.assertIsNone(frame["declaredCount"])
        self.assertIsNone(frame["sequence"])
        self.assertEqual((frame["count"], frame["fullHex"]), (16, "81ff"))
        self.assertEqual([state["code"] for state in frame["states"]], [1, 1])

    def test_repeated_payload_at_later_time_is_a_new_snapshot(self):
        data = self.replay([
            record_line(b"\x01", EPOCH),
            record_line(b"\x01", EPOCH + 60),
        ])
        self.assertEqual([frame["epoch"] for frame in data["frames"]], [EPOCH, EPOCH + 60])
        self.assertEqual(data["summary"]["duplicateRecords"], 0)

    def test_export_heading_and_same_time_distinct_records(self):
        first = record_line(b"\x01")
        data = self.replay([
            "搜索内容：收到监测互联互通全量数据包:TYD",
            "导出 3 条 / 已匹配 3 条", first, first,
            record_line(b"\x01\x00"),
        ])
        self.assertEqual(data["summary"]["rawRecords"], 3)
        self.assertEqual(data["summary"]["invalidRecords"], 0)
        self.assertEqual(data["summary"]["duplicateRecords"], 1)
        self.assertEqual(data["summary"]["receiverVariantRecords"], 0)
        self.assertEqual(len(data["frames"]), 2)

    def test_invalid_record_fields_and_wrong_station_are_audited(self):
        valid = record_line(b"\x01")
        lines = [
            valid.replace("hex:01", "hex:01 GG"),
            valid.replace("hex:01", "hex:0"),
            valid.replace(f"time:{EPOCH}", "time:invalid"),
            record_line(b"\x01", source="BAD"),
        ]
        data = self.replay(lines)
        self.assertEqual(data["frames"], [])
        self.assertEqual(data["summary"]["invalidRecords"], 4)
        self.assertEqual(len(data["discarded"]), 4)

    def test_record_snapshots_break_protocol_sequence_continuity(self):
        data = self.replay([
            cl01_line(0x80, b"\x00", 8, 10, EPOCH),
            record_line(b"\x01", EPOCH + 1),
            cl01_line(0x80, b"\x00", 8, 100, EPOCH + 2),
            cl01_line(0x81, struct.pack("<H", 0x8000), 1, 101, EPOCH + 3),
        ])
        self.assertEqual(len(data["frames"]), 4)
        for name in ("gapEvents", "missingPackets", "sequenceResetEvents", "fullMismatchEvents"):
            self.assertEqual(data["summary"][name], 0, name)
        self.assertEqual(data["frames"][-1]["states"][0]["code"], 1)

    def test_shorter_snapshot_invalidates_high_bits_and_matrix_cells(self):
        data = self.replay([record_line(b"\x01\x01"), record_line(b"\x01", EPOCH + 1)])
        self.assertEqual(data["frames"][0]["states"][1]["quality"], "known")
        self.assertEqual(data["frames"][1]["states"][1]["quality"], "unknown")
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "matrix.csv"
            export_full_signal_matrix(data, path)
            with path.open(encoding="utf-8-sig", newline="") as handle:
                rows = list(csv.reader(handle))
        self.assertEqual(len(rows), 17)
        self.assertEqual(rows[9][6:], ["1", ""])

    def test_analyze_exports_record_snapshot_with_epoch_time_fallback(self):
        from signal_route_extractor import analyze

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / "map.json"
            config.write_text(json.dumps(map_config()), encoding="utf-8")
            log = root / "record.log"
            log.write_text(record_line(b"\x01\x01", log_time=""), encoding="utf-8")
            output = root / "out"
            args = argparse.Namespace(
                raw_signal_config=str(config), logs=[str(log)],
                raw_signal_full_only=False, map=str(root / "unused-map.db"),
                output_dir=str(output),
            )
            with patch("map_digit_relation.load_map_devices", return_value=[]):
                report = analyze(args)
            with (output / "frame_state_maps.csv").open(encoding="utf-8-sig", newline="") as handle:
                rows = list(csv.DictReader(handle))
            expected_time = datetime.fromtimestamp(EPOCH, LOCAL_ZONE).strftime("%Y-%m-%d %H:%M:%S")
            self.assertEqual(rows[0]["time"], expected_time)
            self.assertEqual(json.loads(rows[0]["signal_value_map"]), {"S0": 1, "S8": 1})
            self.assertEqual(report["totals"]["frames"], 1)


class DigitRecordLogTests(unittest.TestCase):
    def test_zero_byte_tail_capacity_is_record_padding_but_set_tail_is_reported(self):
        points = [DigitPoint(i + 1, f'P{i}', i, 0, 1, 271) for i in range(4)]
        for payload, padding in ((b'\x03', 4), (b'\x83', 0)):
            report = build_result(points, [decode_packet(record_line(payload), 1)], [])['report']
            self.assertEqual(report['digit']['record_zero_tail_bits'], padding)
            categories = {row['category'] for row in report['anomalies']}
            self.assertEqual('Digit为部分有序配置' in categories, not bool(padding))

    def test_record_decoding_is_lsb_first_with_no_envelope(self):
        packet = decode_packet(record_line(b"\x81\xff"), 7)
        self.assertEqual(packet.source_format, "record")
        self.assertEqual(packet.source_code, "TYD")
        self.assertEqual(packet.count_source, "record_bytes")
        self.assertEqual(packet.declared_count, 16)
        self.assertIsNone(packet.protocol_declared_count)
        self.assertEqual(packet.packet_epoch, EPOCH)
        self.assertIsNone(packet.sequence)
        self.assertEqual(packet.payload, b"\x81\xff")
        bits = dict(packet_full_bits(packet))
        self.assertEqual([bits[index] for index in range(8)], [1, 0, 0, 0, 0, 0, 0, 1])
        self.assertTrue(all(bits[index] == 1 for index in range(8, 16)))

    def test_load_filters_station_rejects_bad_hex_and_orders_snapshots(self):
        lines = [
            "搜索内容：收到监测互联互通全量数据包:TYD",
            record_line(b"\x01", EPOCH + 60, log_time=""),
            record_line(b"\x01", EPOCH, log_time=""),
            record_line(b"\x01", source="BAD"),
            record_line(b"\x01").replace("hex:01", "hex:01 GG"),
            record_line(b"\x01").replace(f"time:{EPOCH}", "time:invalid"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "logs.txt"
            path.write_text("\n".join(lines), encoding="utf-8")
            packets, invalid = load_messages(path, expected_source_code="TYD")
        self.assertEqual([packet.packet_epoch for packet in packets], [EPOCH, EPOCH + 60])
        self.assertEqual(len(invalid), 3)
        self.assertEqual(packets[0].packet_time, datetime.fromtimestamp(EPOCH, LOCAL_ZONE).strftime("%Y-%m-%d %H:%M:%S"))

    def test_shorter_snapshot_clears_latest_states_and_matrix_has_missing_cells(self):
        points = [DigitPoint(i + 1, f"P{i}", 100 + i, 1, 0, 1) for i in range(9)]
        packets = [
            decode_packet(record_line(b"\x01\x01", log_time=""), 1),
            decode_packet(record_line(b"\x01", EPOCH + 1, log_time=""), 2),
        ]
        result = build_result(points, packets, [])
        self.assertEqual({row["bit_position"] for row in result["latest_states"]}, set(range(8)))
        self.assertEqual(result["report"]["decoding"]["integrity_gap_events"], 0)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "matrix.csv"
            write_full_signal_matrix(path, points, packets)
            with path.open(encoding="utf-8-sig", newline="") as handle:
                rows = list(csv.reader(handle))
        self.assertTrue(all(rows[0][6:]))
        self.assertEqual(rows[1][6:], ["1", "1"])
        self.assertEqual(rows[9][6:], ["1", ""])

    def test_digit_analyze_replays_records_using_real_sqlite_map_and_ordered_ini(self):
        from signal_route_extractor import analyze

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            digit = root / "Digit.ini"
            names = ["S0-H", *[f"AUX{i}" for i in range(1, 8)], "S8-H"]
            digit.write_text(
                "[开关量]\n总路数=9\n" + "\n".join(
                    f"{i + 1}={name},{100 + i},1,0,1,"
                    for i, name in enumerate(names)
                ), encoding="utf-8",
            )
            map_path = root / "station.map"
            with sqlite3.connect(map_path) as conn:
                conn.execute("CREATE TABLE t_station (code TEXT,name TEXT)")
                conn.execute("INSERT INTO t_station VALUES ('162645600','测试站')")
                for table in ("signal", "switch", "track_circuit"):
                    conn.execute(f"CREATE TABLE t_{table}_comm (code TEXT,name TEXT,stcode TEXT)")
                conn.executemany(
                    "INSERT INTO t_signal_comm VALUES (?,?,?)",
                    [("162645600s0", "S0", "162645600"), ("162645600s8", "S8", "162645600")],
                )
            log = root / "record.log"
            log.write_text("\n".join([
                record_line(b"\x01\x01", log_time=""),
                record_line(b"\x01", EPOCH + 1, log_time=""),
            ]), encoding="utf-8")
            output = root / "out"
            report = analyze(argparse.Namespace(
                raw_signal_config=str(digit), logs=[str(log)], station_code=["1626456"],
                raw_signal_full_only=False, map=str(map_path), output_dir=str(output),
                mapcode_dir=str(root / "mapcode"),
            ))
            with (output / "frame_state_maps.csv").open(encoding="utf-8-sig", newline="") as handle:
                frames = list(csv.DictReader(handle))
            with (output / "full_signal_by_time.csv").open(encoding="utf-8-sig", newline="") as handle:
                matrix = list(csv.reader(handle))
            self.assertEqual(report["totals"]["frames"], 2)
            self.assertTrue(all(frame["time"] for frame in frames))
            self.assertEqual(json.loads(frames[0]["signal_value_map"]), {"S0": 1, "S8": 1})
            self.assertEqual(json.loads(frames[1]["signal_value_map"]), {"S0": 1, "S8": -1})
            self.assertEqual(matrix[9][1:3], ["S8-H", "108"])
            self.assertEqual(matrix[9][6:], ["1", ""])


if __name__ == "__main__":
    unittest.main()
