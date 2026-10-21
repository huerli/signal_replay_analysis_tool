import sqlite3
from pathlib import Path
import sys
import tempfile
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from map_digit_relation import (
    build_relations, canonical_name, load_map_devices, switch_numbers, load_switch_aliases,
)
from tyd_digit_parser import load_digit


class MapDigitRelationTests(unittest.TestCase):
    def test_double_slip_positions_follow_configured_half(self):
        from tyd_digit_parser import DigitPoint
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "teee.ini").write_text(
                "[交分道岔列表]\n1=73,77\n2=75,71\n", encoding="gb18030")
            aliases = load_switch_aliases(root / "Digit.ini")
        self.assertEqual(aliases, {"77": "73", "71": "75"})
        devices = [dict(map_type="switch", map_code=n, map_name=n, map_norm=n)
                   for n in ("71", "73", "75", "77")]
        names = ("69/73<71>-L", "69/73<71>-U", "75<77>-L", "75<77>-U")
        points = [DigitPoint(i + 1, name, i, 0, 1, 271) for i, name in enumerate(names)]
        rows, _ = build_relations(devices, points, aliases)
        for name, expected in (("73", {0, 1}), ("77", {0, 1}),
                               ("75", {2, 3}), ("71", {2, 3})):
            self.assertEqual({r["digit_bit_position"] for r in rows if r["map_name"] == name}, expected)

    def test_name_normalization_and_switch_boundaries(self):
        self.assertEqual(canonical_name("SⅠ"), "SI")
        self.assertEqual(switch_numbers("1/3-L"), {"1", "3"})
        self.assertEqual(switch_numbers("19<21>/25<23>-L"), {"19", "21", "25", "23"})
        self.assertEqual(switch_numbers("1尖-L"), {"1"})
        self.assertEqual(switch_numbers("1#J1摄像头状态-L"), set())

    def test_map_signal_switch_and_track_are_mapped_by_name_boundary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            digit = root / "digit.ini"
            names = [
                "D1-A", "D1-B", "D1-DS", "D10-A",
                "1/3-L", "1/3-U", "1/3-DS", "1/3-DF",
                "1尖-L", "1#J1摄像头状态-L",
                "1DG-H", "1DG-B", "1DG-LXJ驱动",
            ]
            digit.write_text(
                "[开关量]\n总路数=13\n"
                + "\n".join(
                    f"{index}={name},{index - 1},1,0,1,"
                    for index, name in enumerate(names, 1)
                ),
                encoding="utf-8",
            )
            map_path = root / "station.map"
            with sqlite3.connect(map_path) as conn:
                for table in ("signal", "switch", "track_circuit"):
                    conn.execute(
                        f"CREATE TABLE t_{table}_comm"
                        "(code TEXT,name TEXT,stcode TEXT)"
                    )
                conn.execute(
                    "INSERT INTO t_signal_comm VALUES('s1','D1','162645600')"
                )
                conn.execute(
                    "INSERT INTO t_switch_comm VALUES('w1','1','162645600')"
                )
                conn.execute(
                    "INSERT INTO t_track_circuit_comm VALUES('t1','1DG','162645600')"
                )

            devices = load_map_devices(map_path, "1626456")
            points = load_digit(digit)
            relations, summaries = build_relations(devices, points)

        by_type = {row["map_type"]: row for row in summaries}
        self.assertEqual(by_type["signal"]["primary_bit_positions"], "0,1,2")
        self.assertEqual(
            by_type["switch"]["primary_bit_positions"], "4,5,6,7,8"
        )
        self.assertEqual(by_type["track"]["primary_bit_positions"], "10,11")
        self.assertNotIn("D10-A", by_type["signal"]["primary_digit_names"])
        self.assertNotIn(
            "1#J1摄像头状态-L", by_type["switch"]["primary_digit_names"]
        )
        self.assertEqual(len(relations), 11)


if __name__ == "__main__":
    unittest.main()
