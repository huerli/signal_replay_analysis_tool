import csv
import json
import sqlite3
from pathlib import Path
import sys
import tempfile
import unittest


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from map_digit_relation import (
    build_relations, canonical_name, load_map_devices, switch_numbers, load_switch_aliases,
    generate,
)
from tyd_digit_parser import DigitPoint, load_digit


class MapDigitRelationTests(unittest.TestCase):
    def test_letter_prefixed_switches_keep_identity_and_group_occupancy(self):
        devices = [dict(map_type="switch", map_code=name, map_name=name, map_norm=name)
                   for name in ("W1", "W2", "W3", "1", "W10")]
        names = ("W1-L", "W1-U", "W2-L", "W2-U", "W3-L", "W3-U",
                 "W2-W3-QH", "W2-W3-QB", "W10-L", "W1#J1摄像头状态-L")
        points = [DigitPoint(i + 1, name, i, 0, 1, 271) for i, name in enumerate(names)]
        rows, _ = build_relations(devices, points)
        for name in ("W1", "W2", "W3", "W10"):
            mapped = {row["digit_name"] for row in rows if row["map_name"] == name}
            expected = {name + "-L"}
            if name != "W10":
                expected.add(name + "-U")
            if name in {"W2", "W3"}:
                expected.update({"W2-W3-QH", "W2-W3-QB"})
            self.assertEqual(mapped, expected)
        self.assertFalse(any(row["map_name"] == "1" for row in rows))

    def test_signal_map_metadata_survives_csv_export_and_controls_h_aspect(self):
        from export_digit_code_map import build_code_map, load_primary_relations
        from raw_signal_decode import map_device, parse_config
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            map_path = root / "station.map"
            with sqlite3.connect(map_path) as conn:
                conn.execute("CREATE TABLE t_signal_comm "
                             "(code TEXT,name TEXT,stcode TEXT,function_type INTEGER,attach INTEGER)")
                for table in ("switch", "track_circuit"):
                    conn.execute(f"CREATE TABLE t_{table}_comm (code TEXT,name TEXT,stcode TEXT)")
                conn.executemany("INSERT INTO t_signal_comm VALUES(?,?,?,?,?)", [
                    ("s1", "S", "162623800", 1, 0),
                    ("d1", "D1", "162623800", 5, 0),
                    ("d2", "D2", "162623800", 5, 1),
                    ("other", "D9", "162623900", 5, 0),
                ])
            digit = root / "Digit.ini"
            digit.write_text("[开关量]\n1=S-H,0,0,1,271,\n"
                             "2=D1-H,1,0,1,271,\n3=D2-H,2,0,1,271,\n", encoding="utf-8")
            devices = load_map_devices(map_path, "1626238")
            self.assertEqual({row["map_name"]: (row["map_function_type"], row["map_attach"])
                              for row in devices}, {"S": (1, 0), "D1": (5, 0), "D2": (5, 1)})
            output = root / "mapping"
            generate(map_path, digit, "1626238", output)
            for filename in ("map_digit_relations.csv", "map_primary_relations.csv",
                             "map_device_summary.csv", "signal_bit_mapping.csv", "map_unmatched.csv"):
                with (output / filename).open(encoding="utf-8-sig", newline="") as handle:
                    reader = csv.DictReader(handle)
                    self.assertIn("map_function_type", reader.fieldnames)
                    self.assertIn("map_attach", reader.fieldnames)
            table = build_code_map(load_primary_relations(output / "map_primary_relations.csv"))
            config = root / "mapping.json"
            config.write_text(json.dumps({
                "stationName": "忻州西", "stationCode": "162623800", "sourceStaCode": "XZX",
                "mappingOnly": True, "codeMapData": table,
            }), encoding="utf-8")
            _, replay_devices, logic = parse_config(config)
            colors = {device["name"]: map_device(device, {0: 1, 1: 1, 2: 1}, logic)["code"]
                      for device in replay_devices}
            self.assertEqual(colors, {"D1": 4, "D2": 1, "S": 1})
        self.assertEqual(table["lightList"], [
            "D1,4,D1-H;4;0;1", "D2,4,D2-H;1;0;2", "S,4,S-H;1;0;0",
        ])
        self.assertEqual(table["signalMetadata"], {
            "D1": {"functionType": 5, "attach": 0},
            "D2": {"functionType": 5, "attach": 1},
            "S": {"functionType": 1, "attach": 0},
        })

    def test_track_occupancy_can_omit_only_terminal_dg(self):
        sections = ("1-5DG", "3-7DG", "8DG", "W1DG", "W2-W3DG")
        devices = [dict(map_type="track", map_code=name, map_name=name,
                        map_norm=canonical_name(name)) for name in sections]
        names = [name[:-2] + "-" + suffix
                 for name in sections for suffix in ("QH", "QB")]
        names += ["1-QH", "5-QB", "18-QH", "18-QB", "W2-QH", "W3-QB",
                  "1-5-H", "W1-B", "8-L"]
        points = [DigitPoint(i + 1, name, i, 0, 1, 271)
                  for i, name in enumerate(names)]
        rows, summaries = build_relations(devices, points)
        self.assertEqual(len(rows), 2 * len(sections))
        for name in sections:
            with self.subTest(section=name):
                related = [row for row in rows if row["map_name"] == name]
                self.assertEqual([row["digit_name"] for row in related],
                                 [name[:-2] + "-QH", name[:-2] + "-QB"])
                self.assertEqual([row["relation_suffix"] for row in related], ["QH", "QB"])
                self.assertTrue(all(row["is_primary"] for row in related))
                self.assertTrue(all(row["match_rule"] == "track_occupancy_terminal_dg_omitted"
                                    for row in related))
        self.assertTrue(all(row["primary_count"] == 2 for row in summaries))

    def test_exact_track_indications_take_priority_over_terminal_dg_alias(self):
        for exact_names in (("8DG-H", "8DG-B"), ("8DG-QH", "8DG-QB")):
            with self.subTest(exact=exact_names):
                devices = [dict(map_type="track", map_code="8DG", map_name="8DG", map_norm="8DG")]
                names = ["8-QH", "8-QB", *exact_names]
                points = [DigitPoint(i + 1, name, i, 0, 1, 271)
                          for i, name in enumerate(names)]
                rows, _ = build_relations(devices, points)
                self.assertEqual([row["digit_name"] for row in rows], list(exact_names))
                self.assertTrue(all(row["match_rule"] == "track_base_exact" for row in rows))

        devices = [dict(map_type="track", map_code=name, map_name=name, map_norm=name)
                   for name in ("8", "8DG")]
        points = [DigitPoint(i + 1, name, i, 0, 1, 271)
                  for i, name in enumerate(("8-QH", "8-QB"))]
        rows, _ = build_relations(devices, points)
        self.assertEqual({row["map_name"] for row in rows}, {"8"})

    def test_json_export_preserves_red_and_white_occupancy_refs(self):
        from export_digit_code_map import build_code_map
        devices = [dict(map_type="track", map_code=name, map_name=name, map_norm=name)
                   for name in ("W2-W3DG", "IG")]
        names = ("W2-W3-QH", "W2-W3-QB", "IG-H", "IG-B")
        points = [DigitPoint(i + 1, name, i, 0, 1, 271)
                  for i, name in enumerate(names)]
        rows, _ = build_relations(devices, points)
        grouped = {(kind, name): [row for row in rows if row["map_name"] == name]
                   for kind, name in (("track", "W2-W3DG"), ("track", "IG"))}
        self.assertEqual(build_code_map(grouped)["railwayList"], [
            "IG,0,0,1,1,0,1,2,IG-H;0;0;2,IG-B;0;0;3",
            "W2-W3DG,0,0,1,1,0,1,2,W2-W3-QH;0;0;0,W2-W3-QB;0;0;1",
        ])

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
            self.assertTrue(all(row["map_function_type"] == 0 and row["map_attach"] == 0
                                for row in devices))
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
