"""The map signal type distinguishes a blue shunting closure from train red."""

from argparse import Namespace
import csv
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from raw_signal_decode import digit_signal_aspect_code, map_device, parse_config
from signal_route_extractor import _digit_replay_value, analyze


class DigitSignalTypeTests(unittest.TestCase):
    def test_export_signal_reference_values_are_platform_states_not_aspect_numbers(self):
        from export_digit_code_map import build_code_map
        expected = {"H": 1, "L": 2, "U": 2, "B": 3, "A": 4,
                    "UU": 2, "USU": 2, "HS": 5, "BR": 5, "BS": 3,
                    "LS": 2, "US": 2, "LU": 2, "HB": 2}
        rows = [dict(digit_name="SD-" + suffix, relation_suffix=suffix,
                     digit_bit_position=i) for i, suffix in enumerate(expected)]
        entry = build_code_map({("signal", "SD"): rows})["lightList"][0]
        values = {r.split(";")[0][3:]: int(r.split(";")[1]) for r in entry.split(",")[2:]}
        self.assertEqual(values, expected)

    def test_export_signal_references_follow_reversed_lamp_order(self):
        from export_digit_code_map import build_code_map
        suffixes = ["H", "L", "U", "B", "A", "LL", "UU", "USU",
                    "HS", "BR", "BS", "LS", "US", "LU", "HB"]
        rows = [dict(digit_name="S-" + suffix, relation_suffix=suffix,
                     digit_bit_position=i) for i, suffix in enumerate(reversed(suffixes))]
        entry = build_code_map({("signal", "S"): rows})["lightList"][0]
        self.assertEqual([ref.split(";", 1)[0] for ref in entry.split(",")[2:]],
                         ["S-" + suffix for suffix in reversed(suffixes)])

    def test_complete_zero_switch_indications_are_four_open_not_missing(self):
        related = [dict(relation_suffix=suffix, qualifier='', digit_bit_position=i)
                   for i, suffix in enumerate(('L', 'U'))]
        self.assertEqual(_digit_replay_value('switch', related, {0: 0, 1: 0}), 4)
        self.assertEqual(_digit_replay_value('switch', related, {0: 0}), -1)
        self.assertEqual(_digit_replay_value('switch', related, {0: 1, 1: 1}), -1)

    def test_closed_indication_uses_explicit_map_type_and_attachment(self):
        for function_type, attach, expected in ((5, 0, 4), (5, 1, 1), (1, 0, 1),
                                                (2, 1, 1), (0, 0, 1), ('5', '0', 4)):
            with self.subTest(function_type=function_type, attach=attach):
                related = [dict(relation_suffix='H', qualifier='', digit_bit_position=0,
                                map_function_type=function_type, map_attach=attach)]
                self.assertEqual(_digit_replay_value('signal', related, {0: 1}), expected)
                self.assertEqual(_digit_replay_value('signal', related, {0: 0}), -1)
                self.assertEqual(_digit_replay_value('signal', related, {}), -1)
        self.assertEqual(digit_signal_aspect_code('B', 5, 0), 3)
        self.assertEqual(digit_signal_aspect_code('BR', 5, 0), 8)

    def test_exported_mapping_metadata_survives_json_replay(self):
        from export_digit_code_map import build_code_map
        grouped = {('signal', name): [dict(digit_name=name + '-H', relation_suffix='H',
                                          digit_bit_position=i, map_function_type=kind, map_attach=0)]
                   for i, (name, kind) in enumerate((('D1', 5), ('S', 1)))}
        table = build_code_map(grouped)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'mapping.json'
            path.write_text(json.dumps(dict(
                stationName='忻州西', stationCode='162623800', sourceStaCode='XZX',
                mappingOnly=True, codeMapData=table)), encoding='utf-8')
            _, devices, logic = parse_config(path)
        states = {device['name']: map_device(device, {0: 1, 1: 1}, logic)['code'] for device in devices}
        self.assertEqual(states, {'D1': 4, 'S': 1})

    def test_record_replay_emits_blue_shunting_and_red_train_with_correct_station(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            station_dir = root / '忻州西 '
            station_dir.mkdir()
            digit = station_dir / '忻州西Digit.ini'
            digit.write_text('[开关量]\n1=D1-H,10,0,1,271\n2=D1-B,11,0,1,271\n'
                             '3=S-H,12,0,1,271\n4=S-L,13,0,1,271\n', encoding='utf-8')
            (station_dir / '忻州西CONDLL.ini').write_text('invalid sidecar must be ignored')
            map_path = root / 'station.map'
            with sqlite3.connect(map_path) as conn:
                conn.execute('CREATE TABLE t_station (code TEXT,name TEXT)')
                conn.execute("INSERT INTO t_station VALUES ('162623800','忻州西')")
                conn.execute('CREATE TABLE t_signal_comm '
                             '(code TEXT,name TEXT,stcode TEXT,function_type INTEGER,attach INTEGER)')
                conn.executemany('INSERT INTO t_signal_comm VALUES (?,?,?,?,?)',
                                 [('162623800s1', 'D1', '162623800', 5, 0),
                                  ('162623800s2', 'S', '162623800', 1, 0)])
                for kind in ('switch', 'track_circuit'):
                    conn.execute(f'CREATE TABLE t_{kind}_comm (code TEXT,name TEXT,stcode TEXT)')
            log = root / 'record.log'
            log.write_text('\n'.join(
                f'2026-10-29 00:00:{i:02d}.000 收到监测互联互通全量数据包:XZX,'
                f'time:{1793203200 + i},hex:{byte:02x}'
                for i, byte in enumerate((0x05, 0x0A, 0x00))), encoding='utf-8')
            output = root / 'out'
            analyze(Namespace(raw_signal_config=str(digit), logs=[str(log)],
                              signal_source='record', raw_signal_full_only=False,
                              map=str(map_path), station_code=['1626238'], output_dir=str(output),
                              mapcode_dir=str(root / 'mapcode')))
            with (output / 'frame_state_maps.csv').open(encoding='utf-8-sig') as f:
                frames = list(csv.DictReader(f))
            self.assertEqual([json.loads(r['signal_value_map']) for r in frames],
                             [{'D1': 4, 'S': 1}, {'D1': 3, 'S': 2}, {'D1': -1, 'S': -1}])
            report = json.loads((output / 'raw_signal_decode_report.json').read_text())
            self.assertEqual(report['station'], dict(
                letter_code='XZX', name='忻州西', map_station_code='162623800'))
            code_map_path = root / 'mapcode/code1626238.json'
            self.assertTrue(code_map_path.is_file())
            envelope = json.loads(code_map_path.read_text(encoding='utf-8'))
            self.assertEqual(envelope['stationName'], '忻州西')
            self.assertEqual(envelope['stationCode'], '162623800')
            self.assertIsInstance(envelope['codeMapData'], str)
            code_map = json.loads(envelope['codeMapData'])
            self.assertEqual(list(code_map), [
                'lightList', 'switchList', 'addSwitch', 'railwayList',
                'logicList', 'srcSpecialDict',
            ])
            self.assertNotIn('signalMetadata', code_map)
            mapping_report = json.loads((output / 'mapping_report.json').read_text())
            self.assertEqual(mapping_report['code_map_file'], str(code_map_path.resolve()))


if __name__ == '__main__':
    unittest.main()
