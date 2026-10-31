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
            "D1,4,D1-H;4;0;1", "D2,1,D2-H;1;0;2", "S,1,S-H;1;0;0",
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
            "W2-W3DG,0,0,1,1,0,1,2,W2-W3-QH;0;0;0,W2-W3-QB;0;0;1",
            "IG,0,0,1,1,0,1,2,IG-H;0;0;2,IG-B;0;0;3",
        ])

    def test_envelope_escapes_roman_display_name_inside_code_map_string(self):
        from export_digit_code_map import write_code_map
        grouped = {("signal", "SⅥ"): [dict(digit_name="SVI-H", relation_suffix="H",
                                              digit_bit_position=10)]}
        with tempfile.TemporaryDirectory() as directory:
            path = write_code_map(grouped, "1626456", directory, station_name="太原东")
            raw = path.read_text(encoding="utf-8")
            envelope = json.loads(raw)
            self.assertIn(r'S\u2165,1,SVI-H', envelope["codeMapData"])
            self.assertIn(r'S\\u2165,1,SVI-H', raw)
            self.assertEqual(json.loads(envelope["codeMapData"])["lightList"],
                             ["SⅥ,1,SVI-H;1;0;10"])

    def test_switch_export_prefers_single_indications_with_linked_fallback(self):
        from export_digit_code_map import build_code_map, group_relations
        rows = [dict(map_type="switch", map_name="10", digit_name=name,
                     relation_suffix=suffix, digit_bit_position=bit)
                for name, suffix, bit in (("10/12-L", "L", 263),
                    ("10/12-U", "U", 265), ("10-L", "L", 3693),
                    ("10-U", "U", 3694), ("10/12-DS", "DS", 258),
                    ("10/12-DF", "DF", 259))]
        self.assertEqual(build_code_map(group_relations(rows))["switchList"], [
            "10,4,10-L;2;0;3693,10-U;3;0;3694,10/12-DS;4;0;258,10/12-DF;4;0;259"])
        partial = [row for row in rows if row["digit_name"] != "10-U"]
        self.assertIn("10/12-U;3;0;265",
                      build_code_map(group_relations(partial))["switchList"][0])

    def test_switch_export_excludes_model_specific_indications(self):
        from export_digit_code_map import build_code_map, group_relations
        rows = [dict(map_type="switch", map_name="11", digit_name=name,
                     relation_suffix=suffix, digit_bit_position=bit)
                for name, suffix, bit in (("11-L", "L", 10), ("11-U", "U", 11),
                                          ("11(ZYJ6)-L", "L", 20),
                                          ("11(ZYJ6)-U", "U", 21),
                                          ("11（ZYJ6）-U", "U", 22))]
        self.assertEqual(build_code_map(group_relations(rows))["switchList"],
                         ["11,4,11-L;2;0;10,11-U;3;0;11"])
        self.assertEqual(build_code_map(group_relations(rows[2:]))["switchList"], [])

    def test_track_export_prefers_exact_occupancy_names(self):
        from export_digit_code_map import build_code_map, group_relations
        rows = [dict(map_type="track", map_name="15/23G", digit_name=name,
                     relation_suffix=suffix, digit_bit_position=bit)
                for name, suffix, bit in (("15/23G(ZPW2000)-H", "H", 504),
                                          ("15/23G-H", "H", 505),
                                          ("15/23G-B", "B", 506))]
        self.assertEqual(build_code_map(group_relations(rows))["railwayList"], [
            "15/23G,0,0,1,1,0,1,2,15/23G-H;0;0;505,15/23G-B;0;0;506"])
        # Stations with only a qualified indication still retain their mapping.
        self.assertIn("15/23G(ZPW2000)-H;0;0;504",
                      build_code_map(group_relations(rows[:1]))["railwayList"][0])

    def test_export_turnout_does_not_merge_tip_and_frog_indications(self):
        from export_digit_code_map import build_code_map, group_relations
        devices = [dict(map_type="switch", map_name="1", map_norm="1", map_code="w1")]
        points = [DigitPoint(bit + 1, name, bit, 0, 0, 271) for name, bit in (
            ("1/3-L", 4), ("1/3-U", 6), ("1尖-L", 6931),
            ("1尖-U", 6932), ("1心-L", 6936), ("1心-U", 6937))]
        relations, _ = build_relations(devices, points)
        self.assertEqual(build_code_map(group_relations(relations))["switchList"],
                         ["1,4,1/3-L;2;0;4,1/3-U;3;0;6"])

    def test_export_switch_lists_normal_before_reverse_regardless_of_bit_order(self):
        from export_digit_code_map import build_code_map, group_relations
        rows = [dict(map_type="switch", map_name=name, digit_name=name + "-" + suffix,
                     relation_suffix=suffix, digit_bit_position=str(bit))
                for name in ("3", "1")
                for suffix, bit in (("DF", 0), ("DS", 1), ("U", 2), ("L", 5))]
        result = build_code_map(group_relations(rows))["switchList"]
        self.assertEqual(result, [
            "3,4,3-L;2;0;5,3-U;3;0;2,3-DS;4;0;1,3-DF;4;0;0",
            "1,4,1-L;2;0;5,1-U;3;0;2,1-DS;4;0;1,1-DF;4;0;0",
        ])

    def test_code_map_preserves_configuration_order_per_device_type(self):
        from export_digit_code_map import build_code_map, group_relations
        from map_digit_relation import load_map_element_order, order_map_devices

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            digit = root / "stationDigit.ini"
            digit.write_text("[开关量]\n", encoding="utf-8")
            (root / "stationCONDLL.ini").write_text(
                "[信号机]\n1=0,D9,D9-H;0;0\n2=0,D1,D1-H;0;1\n"
                "3=0,D3,D3-H;0;2\n"
                "[道岔]\n1=0,3,3-L;0;3\n2=0,1,1-L;0;4\n"
                "3=0,2,2-L;0;5\n",
                encoding="gb18030",
            )
            (root / "teee.ini").write_text(
                "[区段列表]\n1=2DG,1,\n2=1DG,1,\n",
                encoding="gb18030",
            )
            devices = [
                dict(map_type=kind, map_code=name, map_name=name, map_norm=name)
                for kind, names in (
                    ("signal", ("D1", "D3", "D9")),
                    ("switch", ("1", "2", "3")),
                    ("track", ("1DG", "2DG")),
                )
                for name in names
            ]
            ordered = order_map_devices(devices, digit)
            self.assertEqual([row["map_name"] for row in ordered], [
                "D9", "D1", "D3", "3", "1", "2", "2DG", "1DG",
            ])
            self.assertEqual(load_map_element_order(digit), {
                "signal": ["D9", "D1", "D3"],
                "switch": ["3", "1", "2"],
                "track": ["2DG", "1DG"],
            })
            points = [
                DigitPoint(i + 1, name, i, 0, 1, 271)
                for i, name in enumerate((
                    "D9-H", "D1-H", "D3-H",
                    "3-L", "1-L", "2-L",
                    "2-QH", "2-QB", "1-QH", "1-QB",
                ))
            ]
            relations, _ = build_relations(ordered, points)
            code_map = build_code_map(group_relations(relations))
        self.assertEqual([
            entry.split(",", 1)[0] for entry in code_map["lightList"]
        ], ["D9", "D1", "D3"])
        self.assertEqual([
            entry.split(",", 1)[0] for entry in code_map["switchList"]
        ], ["3", "1", "2"])
        self.assertEqual([
            entry.split(",", 1)[0] for entry in code_map["railwayList"]
        ], ["2DG", "1DG"])

    def test_platform_code_map_is_written_as_bare_schema_with_station_name(self):
        from export_digit_code_map import build_code_map, write_code_map
        devices = [dict(map_type="signal", map_code="D1", map_name="D1",
                        map_norm="D1", map_function_type=5, map_attach=0)]
        points = [DigitPoint(1, "D1-H", 0, 0, 1, 271)]
        relations, _ = build_relations(devices, points)
        grouped = {("signal", "D1"): relations}
        self.assertEqual(build_code_map(grouped, include_signal_metadata=False), {
            "lightList": ["D1,4,D1-H;4;0;0"],
            "switchList": [],
            "addSwitch": [],
            "railwayList": [],
            "logicList": [],
            "srcSpecialDict": {
                "fjSwitchNameList": [],
                "bsSignalList": [],
                "telStaCode": "",
                "enableDcDs": 0,
            },
        })
        with tempfile.TemporaryDirectory() as directory:
            output = write_code_map(grouped, "1626238", directory)
            self.assertEqual(output.name, "code1626238.json")
            self.assertEqual(json.loads(output.read_text(encoding="utf-8")), {
                "lightList": ["D1,4,D1-H;4;0;0"],
                "switchList": [],
                "addSwitch": [],
                "railwayList": [],
                "logicList": [],
                "srcSpecialDict": {
                    "fjSwitchNameList": [],
                    "bsSignalList": [],
                    "telStaCode": "",
                    "enableDcDs": 0,
                },
            })
            self.assertEqual(output.read_text(encoding="utf-8").count("\n"), 0)
            with self.assertRaisesRegex(ValueError, "7位数字"):
                write_code_map(grouped, "162623", directory)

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
            by_type["switch"]["primary_bit_positions"], "4,5,6,7"
        )
        self.assertEqual(by_type["track"]["primary_bit_positions"], "10,11")
        self.assertNotIn("D10-A", by_type["signal"]["primary_digit_names"])
        self.assertNotIn(
            "1#J1摄像头状态-L", by_type["switch"]["primary_digit_names"]
        )
        self.assertEqual(len(relations), 10)


if __name__ == "__main__":
    unittest.main()
