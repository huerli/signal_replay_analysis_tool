import csv
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from tyd_digit_parser import (
    build_result, decode_packet, load_digit, load_messages,
    packet_change_records, parse_and_write, write_full_signal_matrix, DigitPoint,
)


def packet(kind, count, payload, sequence=1, epoch=1792460358):
    return (
        b"\x8fJCS" + b"TYD" + b"\x00\x00\xe0\x17" + bytes([kind])
        + struct.pack("<HI", count, epoch) + payload
        + struct.pack("<I", sequence) + b"\xff"
    )


def line(raw, time="2026-10-20 09:32:22.411"):
    return (
        f"[1] {time} INFO recv_cl_client:10.72.137.19:56392,"
        f"srcStaCode:TYD,reportTime:1792460305,"
        f"whole_pack_hex:{raw.hex(' ')}"
    )


class TydDigitParserTests(unittest.TestCase):
    def test_digit_export_encodings_and_padded_rows(self):
        text = (
            "[开关量]\n总路数=2\n"
            "1   =QZH1架    ,3   ,17   ,0   ,280   \n"
            "2=信号-L,4,11,1,1,\n"
        )
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "Digit.ini"
            for encoding in ("utf-8", "utf-8-sig", "gbk", "gb18030", "utf-16"):
                with self.subTest(encoding=encoding):
                    path.write_bytes(text.encode(encoding))
                    self.assertEqual(load_digit(path), [
                        DigitPoint(1, "QZH1架", 3, 17, 0, 280),
                        DigitPoint(2, "信号-L", 4, 11, 1, 1),
                    ])


    def test_full_matrix_uses_file_order_raw_bits_and_independent_times(self):
        points = [DigitPoint(i + 1, str(i), 100 - i, 1, 1, 1) for i in range(10)]
        packets = [
            decode_packet(line(packet(0x80, 10, b"\x01\x02")), 1),
            decode_packet(line(packet(0x81, 1, struct.pack("<H", 0x8001))), 2),
            decode_packet(line(packet(0x80, 8, b"\x02")), 3),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "matrix.csv"
            write_full_signal_matrix(path, points, packets)
            with path.open(encoding="utf-8-sig", newline="") as handle:
                rows = list(csv.reader(handle))
        self.assertEqual(len(rows[0]), 8)
        self.assertIn("line=1", rows[0][6])
        self.assertIn("line=3", rows[0][7])
        self.assertEqual(rows[1][6:], ["1", "0"])
        self.assertEqual(rows[2][6:], ["0", "1"])
        self.assertEqual(rows[10][6:], ["1", ""])

    def test_digit_mapping_inversion_and_change_decoding(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            digit = root / "digit.ini"
            digit.write_text(
                "[开关量]\n总路数=2\n"
                "1=信号1,9,41,0,1,\n"
                "2=信号2,3,42,1,1,\n",
                encoding="utf-8",
            )
            log = root / "search.txt"
            log.write_text(
                "\n".join([
                    line(packet(0x80, 16, b"\x03\x00", sequence=10)),
                    line(packet(0x81, 2, struct.pack("<HH", 0x0000, 0x8001), sequence=12)),
                ]),
                encoding="utf-8",
            )
            points = load_digit(digit)
            messages, invalid = load_messages(log)

        self.assertEqual([point.name for point in points], ["信号1", "信号2"])
        self.assertTrue(all(message.complete for message in messages))
        self.assertEqual(invalid, [])
        result = build_result(points, messages, invalid)
        self.assertEqual(len(result["events"]), 2)
        self.assertEqual(result["events"][1]["raw_value"], 1)
        self.assertEqual(result["events"][1]["logical_value"], 0)
        self.assertEqual(result["events"][1]["device_name"], "信号2")
        self.assertEqual(
            [
                state["device_name"] for state in result["latest_states"]
                if state["device_name"]
            ],
            ["信号1", "信号2"],
        )

    def test_truncated_full_is_partial_and_missing_baseline_is_reported(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            digit = root / "digit.ini"
            digit.write_text(
                "[开关量]\n1=A,0,1,0,1,\n2=B,1,1,0,1,\n",
                encoding="utf-8",
            )
            truncated = packet(0x80, 12019, b"\x01\x02\x03\x04\x05")
            log = root / "search.txt"
            log.write_text(
                "\n".join([
                    line(packet(0x81, 1, struct.pack("<H", 0x0000), sequence=10)),
                    line(truncated, "2026-10-20 09:32:50.000"),
                    line(packet(0x81, 1, struct.pack("<H", 0x8000), sequence=20),
                         "2026-10-20 09:33:00.000"),
                ]),
                encoding="utf-8",
            )
            report = parse_and_write(digit, log, root / "out")

            self.assertTrue((root / "out" / "change_events.csv").is_file())
            summary = json.loads(
                (root / "out" / "summary.json").read_text(encoding="utf-8")
            )

        self.assertEqual(report["messages"]["truncated_full"], 1)
        self.assertEqual(report["messages"]["complete_full"], 0)
        self.assertEqual(report["decoding"]["integrity_gap_events"], 0)
        categories = {item["category"] for item in report["anomalies"]}
        self.assertIn("缺少完整全量基线", categories)
        self.assertIn("全量报文导出截断", categories)
        self.assertEqual(summary["station"]["letter_code"], "TYD")

    def test_packet_header_and_lsb_first_change_word(self):
        decoded = decode_packet(
            line(packet(0x81, 2, struct.pack("<HH", 0x8005, 0x0100))), 1
        )
        records = list(packet_change_records(decoded))
        self.assertEqual(records, [(0, 5, 1), (1, 256, 0)])
        self.assertEqual(decoded.source_ip, "10.72.137.19")
        self.assertEqual(decoded.source_port, "56392")


if __name__ == "__main__":
    unittest.main()
