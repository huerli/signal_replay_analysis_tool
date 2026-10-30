"""Protocol and replay tests use synthetic raw frames, independent of source logs."""
import json
import csv
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from raw_signal_decode import (
    build_data, decode_packet, map_device, parse_config, raw_state_map_value,
    export_full_signal_matrix,
    load_snapshot_digit_points,
)
from signal_route_extractor import raw_anomaly_rows, raw_discarded_message_rows, export_raw_replay_events


def packet(kind, count, payload, sequence=1, epoch=1792459350):
    return b'\x8fJCSJWD\x00\x00\xe0\x17' + bytes([kind]) + struct.pack('<HI', count, epoch) + payload + struct.pack('<I', sequence) + b'\xff'


def config():
    return {'stationName': '测试站', 'stationCode': '162644703', 'sourceStaCode': 'JWD',
            'codeMapData': json.dumps({
                'lightList': ['D1,4,H;1;0;0,B;3;0;7'],
                'switchList': ['1,4,L;2;0;1,U;3;0;2'],
                'railwayList': ['1DG,0,2,1,1,0,1,2,red;1;0;1,white;0;0;5'],
                'logicList': [
                    {'logicIndex': 0, 'logicName': 'AND', 'operaType': 1,
                     'vals': [{'isLogic': 0, 'adNum': 3, 'invertBit': 0},
                              {'isLogic': 0, 'adNum': 4, 'invertBit': 1}]},
                    {'logicIndex': 1, 'logicName': 'OR', 'operaType': 2,
                     'vals': [{'isLogic': 1, 'adNum': 0, 'invertBit': 0},
                              {'isLogic': 0, 'adNum': 6, 'invertBit': 0}]}]})}


class RawDecodeTests(unittest.TestCase):
    def test_full_digit_metadata_restores_non_replay_points_and_rejects_wrong_map(self):
        points = [dict(index=i + 1, name=name, ad=i, point_type=44, inverted=0, unit=1)
                  for i, name in enumerate(['D1-A', 'D1-DJ', 'D1-设备报警'])]
        devices = [{'refs': [dict(name='D1-A', adNum=0, isLogic=0, invertBit=0)]}]
        with tempfile.TemporaryDirectory() as directory:
            config_path = Path(directory) / 'map.json'
            config_path.write_text(json.dumps(dict(mappingOnly=True, digitPoints=points)))
            loaded = load_snapshot_digit_points(config_path, devices)
            self.assertEqual(len(loaded), 3)
            data = dict(devices=devices, digitPoints=loaded, frames=[dict(
                kind='full', logTime='T', time='T', logLine=1, count=3, fullHex='05')])
            path = Path(directory) / 'matrix.csv'
            export_full_signal_matrix(data, path)
            with path.open(encoding='utf-8-sig') as handle:
                rows = list(csv.DictReader(handle))
            self.assertEqual([r['name'] for r in rows], [p['name'] for p in points])
            self.assertEqual([r['T'] for r in rows], ['1', '0', '1'])
            devices[0]['refs'][0]['name'] = 'wrong-station'
            self.assertEqual(load_snapshot_digit_points(config_path, devices), [])

    def test_json_full_matrix_keeps_unmapped_bits_and_ignores_change_frames(self):
        data = {
            'devices': [{'refs': [{'name': 'A', 'isLogic': 0, 'adNum': 0, 'invertBit': 1}]}],
            'frames': [
                {'kind': 'full', 'logTime': 'T', 'time': 'T', 'logLine': 1,
                 'count': 9, 'fullHex': '0101'},
                {'kind': 'change', 'logTime': 'T', 'time': 'T', 'logLine': 2},
                {'kind': 'full', 'logTime': 'T', 'time': 'T', 'logLine': 3,
                 'count': 8, 'fullHex': '02'},
            ],
        }
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'full_signal_by_time.csv'
            export_full_signal_matrix(data, path)
            with path.open(encoding='utf-8-sig', newline='') as handle:
                rows = list(csv.reader(handle))
        self.assertEqual(len(rows), 10)
        self.assertEqual(len(rows[0]), 8)
        self.assertNotEqual(rows[0][6], rows[0][7])
        self.assertEqual(rows[1][1], 'A')
        self.assertEqual(rows[1][6:], ['1', '0'])
        self.assertEqual(rows[2][1], '')
        self.assertEqual(rows[9][6:], ['1', ''])

    def test_unknown_state_uses_explicit_map_sentinels(self):
        signal = {'kind': 'signal'}
        switch = {'kind': 'switch'}
        track = {'kind': 'track'}
        unknown = {'code': None, 'quality': 'unknown'}
        self.assertEqual(raw_state_map_value(signal, unknown), -1)
        self.assertEqual(raw_state_map_value(switch, unknown), -1)
        self.assertEqual(raw_state_map_value(track, unknown), 4)
        self.assertEqual(
            raw_state_map_value(signal, {'code': 2, 'quality': 'known'}), 2
        )

    def test_full_count_little_endian_and_lsb(self):
        decoded = decode_packet(packet(0x80, 9, b'\x81\x01', sequence=0x12345678))
        self.assertEqual(decoded['count'], 9)
        self.assertEqual(decoded['sequence'], 0x12345678)
        self.assertEqual(decoded['payload'], b'\x81\x01')
        self.assertEqual(decoded['sourceCode'], 'JWD')

    def test_change_high_bit_is_value_and_low15_is_zero_based_point(self):
        decoded = decode_packet(packet(0x81, 3, struct.pack('<HHH', 0x8000, 0x8007, 0x0100)))
        self.assertEqual(decoded['changes'], [(0, 1), (7, 1), (256, 0)])

    def test_reject_bad_length_end_and_compression(self):
        raw = packet(0x80, 8, b'\x01')
        for broken in (raw[:-1], raw[:-1] + b'\x00', raw + b'\x00', raw[:8] + b'\x01' + raw[9:]):
            with self.subTest(broken=broken):
                with self.assertRaises(ValueError):
                    decode_packet(broken)

    def test_padding_requires_explicit_opt_in_and_must_be_zero(self):
        raw = packet(0x80, 8, b'\x01\x00')
        with self.assertRaises(ValueError):
            decode_packet(raw)
        decoded = decode_packet(raw, allow_full_padding=True)
        self.assertEqual(decoded['payload'], b'\x01')
        self.assertEqual(decoded['paddingBytes'], 1)
        with self.assertRaises(ValueError):
            decode_packet(packet(0x80, 8, b'\x01\x01'), allow_full_padding=True)

    def test_map_priority_nested_logic_inversion_and_unknown(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'config.json'
            path.write_text(json.dumps(config()), encoding='utf-8')
            station, devices, logic = parse_config(path)
        self.assertEqual(devices[2]['points'], [3, 4, 5, 6])
        # Both signal lamps and both switch indications asserted: first wins.
        bits = dict.fromkeys(range(8), 1)
        states = [map_device(device, bits, logic) for device in devices]
        self.assertEqual([state['code'] for state in states], [1, 2, 1])
        self.assertTrue(all(state['conflict'] for state in states))
        # OR is false when AND(3, !4) and bit 6 are false; white remains true.
        bits[6] = 0
        self.assertEqual(map_device(devices[2], bits, logic)['code'], 2)
        bits[4] = 0
        self.assertEqual(map_device(devices[2], bits, logic)['code'], 1)
        del bits[3]
        self.assertIsNone(map_device(devices[2], bits, logic)['code'])
        self.assertIsNone(map_device(devices[0], bits, logic, baseline=False)['code'])

    def replay(self, raws, **options):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg = root / 'config.json'
            cfg.write_text(json.dumps(config()), encoding='utf-8')
            log = root / 'log.txt'
            log.write_text('\n'.join(f'[1] 2026-10-20 09:16:28.443 whole_pack_hex:{raw.hex(" ")}' for raw in raws), encoding='utf-8')
            return build_data(log, cfg, **options)

    def test_track_conflict_details_have_red_and_white_labels(self):
        device = {'kind': 'track', 'default': 0, 'points': [0, 1],
                  'redCode': 1, 'whiteCode': 2,
                  'refs': [{'name': 'G-H', 'adNum': 0, 'isLogic': 0, 'code': None},
                           {'name': 'G-B', 'adNum': 1, 'isLogic': 0, 'code': None}]}
        device['redRefs'] = device['refs'][:1]
        device['whiteRefs'] = device['refs'][1:]
        state = map_device(device, {0: 1, 1: 1}, {})
        self.assertTrue(state['conflict'])
        self.assertEqual([r['code'] for r in state['activeRefs']], [1, 2])
        self.assertEqual([r['label'] for r in state['activeRefs']], ['红光带·占用', '白光带·锁闭'])

    def test_anomalies_distinguish_zero_aspects_from_missing_data(self):
        data = {'station': {'code': '162645600'}, 'issues': [],
                'devices': [{'name': 'D1'}, {'name': 'D2'}, {'name': 'D3'}],
                'frames': [{'logTime': '2026-10-20 09:27:48.661', 'states': [
                    {'quality': 'unknown', 'reason': 'noActiveAspect'},
                    {'quality': 'unknown', 'reason': 'missingBits'},
                    {'quality': 'known', 'conflict': True}]}]}
        rows = {row['category']: row for row in raw_anomaly_rows(data)}
        self.assertEqual(rows['信号灯位未置位']['object_name'], 'D1')
        self.assertEqual(rows['状态数据不完整']['object_name'], 'D2')
        self.assertEqual(rows['设备状态冲突']['object_name'], 'D3')

    def test_extended_signal_aspects_and_unknown_inputs(self):
        from signal_route_extractor import _digit_replay_value
        expected = {'U': 5, 'UU': 6, 'USU': 7, 'HS': 8, 'BR': 8,
                    'BS': 9, 'LS': 10, 'US': 11, 'LU': 12, 'HB': 13}
        for suffix, code in expected.items():
            related = [{'relation_suffix': suffix, 'qualifier': '', 'digit_bit_position': 0}]
            self.assertEqual(_digit_replay_value('signal', related, {0: 1}), code)
            self.assertEqual(_digit_replay_value('signal', related, {0: 0}), -1)
            self.assertEqual(_digit_replay_value('signal', related, {}), -1)

    def test_digit_signal_suffix_mapping_for_replay(self):
        from signal_route_extractor import _digit_replay_value
        from export_digit_code_map import build_code_map
        suffixes = ['H', 'L', 'LL', 'B', 'A', 'DS']
        related = [{"relation_suffix": suffix, "qualifier": "", "digit_bit_position": i,
                    "digit_name": 'D1-' + suffix, "digit_type": 44}
                   for i, suffix in enumerate(suffixes)]
        for i, expected in enumerate([1, 2, 2, 3, 4]):
            bits = dict.fromkeys(range(6), 0)
            bits[i] = 1
            self.assertEqual(_digit_replay_value('signal', related, bits), expected)
        self.assertEqual(_digit_replay_value('signal', related, {1: 1, 2: 1}), 2)
        table = build_code_map({('signal', 'D1'): related})
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'config.json'
            path.write_text(json.dumps({'stationName': '测试', 'stationCode': '162645600',
                                        'sourceStaCode': 'TYD', 'mappingOnly': True,
                                        'codeMapData': table}), encoding='utf-8')
            _, devices, logic = parse_config(path)
        self.assertEqual(len(devices[0]['refs']), 5)
        for i, expected in enumerate([1, 2, 2, 3, 4]):
            bits = dict.fromkeys(range(5), 0)
            bits[i] = 1
            self.assertEqual(map_device(devices[0], bits, logic)['code'], expected)
        self.assertEqual(map_device(devices[0], dict.fromkeys(range(5), 0), logic)['quality'], 'unknown')

    def test_change_records_preserve_order_duplicates_and_unmapped_bits(self):
        data = self.replay([packet(0x81, 3, struct.pack('<HHH', 0x8000, 0, 0x8000 | 12000))], full_only=True)
        self.assertEqual(data['frames'], [])
        events = data['change_events']
        self.assertEqual([(e['record_index'], e['bit_position'], e['raw_value']) for e in events],
                         [(1, 0, 1), (2, 0, 0), (3, 12000, 1)])
        self.assertEqual(events[-1]['device_name'], '')

    def test_snapshot_event_export_keeps_initial_and_aspect_changes(self):
        devices = [{"map_type": "signal", "map_name": "D1", "map_code": "123"}]
        frames = [{"time": str(i), "station_code": "162645600", "station_name": "测试",
                   "source_kind": "raw_interop", "signal_value_map": json.dumps({"D1": value})}
                  for i, value in enumerate([1, 1, 2, 3, 4])]
        with tempfile.TemporaryDirectory() as tmp:
            counts = export_raw_replay_events(Path(tmp), frames, devices)
            with (Path(tmp) / 'signal_events.csv').open(encoding='utf-8-sig') as stream:
                rows = list(csv.DictReader(stream))
            self.assertEqual(counts['signal_events'], 4)
            self.assertEqual([row['time'] for row in rows], ['0', '2', '3', '4'])
            self.assertEqual([row['new_value'] for row in rows], ['4', '3', '3', '4'])
            self.assertEqual([row['raw_new_value'] for row in rows], ['1', '2', '3', '4'])
            self.assertEqual(rows[0]['old_state'], '初始')
            self.assertTrue(all(row['object_code'] == '123' for row in rows))

    def test_full_only_skips_changes_and_compares_no_incremental_state(self):
        raws = [
            packet(0x80, 8, b'\x01', sequence=1),
            packet(0x81, 1, struct.pack('<H', 0), sequence=2),
            packet(0x80, 8, b'\x00', sequence=3),
        ]
        data = self.replay(raws, full_only=True)
        self.assertEqual([frame['sequence'] for frame in data['frames']], [1, 3])
        self.assertEqual(data['frames'][0]['states'][0]['code'], 1)
        self.assertEqual(data['frames'][1]['states'][0]['code'], 4)
        self.assertEqual(data['summary']['skippedChangeFrames'], 1)
        self.assertEqual(len(data['change_events']), 1)
        change = data['change_events'][0]
        self.assertEqual((change['sequence'], change['bit_position'], change['raw_value']), (2, 0, 0))
        self.assertIn('D1', change['device_name'])
        self.assertEqual(change['source_line'], 2)
        self.assertEqual(change['state'], '复位')
        self.assertEqual(data['summary']['fullMismatchEvents'], 0)
        self.assertFalse(any(frame['gap'] for frame in data['frames']))

    def test_multiple_logs_are_merged_and_cross_file_duplicates_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg = root / 'config.json'
            cfg.write_text(json.dumps(config()), encoding='utf-8')
            first = packet(0x80, 8, b'\x00', sequence=1, epoch=1792459350)
            second = packet(0x80, 8, b'\x01', sequence=2, epoch=1792459351)
            log_a = root / 'a.txt'
            log_b = root / 'b.txt'
            log_a.write_text(
                f'[1] 2026-10-20 09:16:28.443 :10.1.1.1:5001,whole_pack_hex:{first.hex(" ")}',
                encoding='utf-8',
            )
            log_b.write_text(
                f'[1] 2026-10-20 09:16:29.443 :10.1.1.2:6002,whole_pack_hex:{first.hex(" ")}\n'
                f'[2] 2026-10-20 09:16:30.443 :10.1.1.2:6002,whole_pack_hex:{second.hex(" ")}',
                encoding='utf-8',
            )
            data = build_data([log_a, log_b], cfg)
        self.assertEqual(data['summary']['uniqueFrames'], 2)
        self.assertEqual(data['summary']['duplicateRecords'], 1)
        self.assertEqual(len(data['summary']['inputFiles']), 2)
        self.assertEqual(data['frames'][0]['states'][0]['code'], 4)
        self.assertEqual(data['frames'][1]['states'][0]['code'], 1)
        self.assertEqual(len(data['discarded']), 1)
        discarded = data['discarded'][0]
        self.assertEqual(discarded['type'], 'exactDuplicate')
        self.assertEqual(discarded['wholeHex'], first.hex(' ').upper())
        self.assertEqual(discarded['sourceIp'], '10.1.1.2')
        self.assertEqual(discarded['sourcePort'], '6002')
        self.assertEqual(discarded['keptIp'], '10.1.1.1')
        self.assertEqual(discarded['keptPort'], '5001')
        rows = raw_discarded_message_rows(data)
        self.assertEqual(rows[0]['category'], '精确重复报文')
        self.assertEqual(rows[0]['source_line'], 1)
        self.assertEqual(rows[0]['source_ip'], '10.1.1.2')
        self.assertEqual(rows[0]['source_port'], '6002')
        self.assertTrue(rows[0]['kept_source'].endswith(':1 (10.1.1.1:5001)'))

    def test_unknown_before_full_and_zero_based_delta_update(self):
        data = self.replay([packet(0x81, 1, struct.pack('<H', 0x8000)),
                            packet(0x80, 8, b'\x00', sequence=2, epoch=1792459351),
                            packet(0x81, 1, struct.pack('<H', 0x8000), sequence=3, epoch=1792459352)])
        self.assertIsNone(data['frames'][0]['states'][0]['code'])
        self.assertEqual(data['frames'][1]['states'][0]['code'], 4)
        self.assertEqual(data['frames'][2]['states'][0]['code'], 1)
        self.assertEqual(data['frames'][2]['changed'], [0])
        self.assertEqual(
            data['summary']['firstFullLogTime'], data['frames'][1]['logTime']
        )
        anomaly_rows = raw_anomaly_rows(data)
        self.assertEqual(len(anomaly_rows), 1)
        self.assertEqual(anomaly_rows[0]['category'], '状态数据不完整')
        self.assertEqual(anomaly_rows[0]['object_name'], 'D1、1、1DG')

    def test_gap_preserves_prior_points_and_applies_change(self):
        data = self.replay([packet(0x80, 8, b'\x00'),
                            packet(0x81, 1, struct.pack('<H', 0x8000), sequence=3, epoch=1792459351),
                            packet(0x80, 8, b'\x01', sequence=4, epoch=1792459352)])
        self.assertEqual(data['summary']['missingPackets'], 1)
        self.assertTrue(data['frames'][1]['gap'])
        self.assertTrue(all(state['quality'] == 'known' for state in data['frames'][1]['states']))
        self.assertEqual(data['frames'][1]['states'][0]['code'], 1)
        self.assertEqual(data['frames'][0]['states'][1], data['frames'][1]['states'][1])
        self.assertTrue(all(state['quality'] == 'known' for state in data['frames'][2]['states']))

    def test_exact_duplicates_and_proven_receiver_extensions_collapse(self):
        original = packet(0x80, 8, b'\x01')
        extension = packet(0x80, 16, b'\x01\xff\x00')
        data = self.replay([extension, original, original])
        self.assertEqual(data['summary']['uniqueFrames'], 1)
        self.assertEqual(data['summary']['duplicateRecords'], 1)
        self.assertEqual(data['summary']['receiverVariantRecords'], 1)
        self.assertEqual(data['summary']['pointCount'], 8)
        self.assertEqual(data['frames'][0]['states'][0]['code'], 1)
        self.assertAlmostEqual(data['summary']['reportClockOffsetSeconds']['median'], 361.557)
        receiver_variant = next(
            item for item in data['discarded'] if item['type'] == 'receiverVariant'
        )
        self.assertEqual(receiver_variant['type'], 'receiverVariant')
        self.assertEqual(
            receiver_variant['wholeHex'], extension.hex(' ').upper()
        )

    def test_differing_receiver_bits_are_not_silently_deduplicated(self):
        data = self.replay([packet(0x80, 8, b'\x01'), packet(0x80, 16, b'\x00\xff\x00')])
        self.assertEqual(data['summary']['uniqueFrames'], 2)
        self.assertEqual(data['summary']['receiverVariantRecords'], 0)
        self.assertEqual(data['summary']['sequenceResetEvents'], 1)

    def test_contiguous_full_mismatch_is_reported_and_full_wins(self):
        data = self.replay([packet(0x80, 8, b'\x00'), packet(0x80, 8, b'\x01', sequence=2, epoch=1792459351)])
        self.assertEqual(data['summary']['fullMismatchEvents'], 1)
        self.assertEqual(data['summary']['missingPackets'], 0)
        self.assertEqual(data['frames'][1]['states'][0]['code'], 1)
        rows = raw_anomaly_rows(data)
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]['time'], '2026-10-20 09:16:28.443')
        self.assertEqual(rows[0]['category'], '全量/增量状态不一致')
        self.assertEqual(rows[0]['object_name'], '码位 0')


if __name__ == '__main__':
    unittest.main()


class DigitSwitchOccupancyTests(unittest.TestCase):
    def test_digit_track_states_distinguish_clear_occupied_and_missing_bits(self):
        from signal_route_extractor import _digit_replay_value
        related = [dict(relation_suffix=suffix, digit_bit_position=i, qualifier="")
                   for i, suffix in enumerate(("H", "B"))]
        for bits, expected in (({0: 0, 1: 0}, 0), ({0: 1, 1: 0}, 1),
                               ({0: 0, 1: 1}, 2), ({0: 1, 1: 1}, 1),
                               ({0: 0}, -1), ({1: 1}, -1), ({}, -1)):
            with self.subTest(bits=bits):
                self.assertEqual(_digit_replay_value("track", related, bits), expected)
        # One missing indication is insufficient to establish a clear section.
        self.assertEqual(_digit_replay_value("track", related[:1], {0: 0}), -1)
        self.assertEqual(_digit_replay_value("track", [], {}), -1)

    def test_complete_turnout_section_name_decodes_its_own_occupancy(self):
        from map_digit_relation import build_relations, canonical_name
        from tyd_digit_parser import DigitPoint
        from signal_route_extractor import _digit_replay_value
        for name in ("51-57DG", "15-39DG"):
            devices = [dict(map_type="track", map_code="track", map_name=name,
                            map_norm=canonical_name(name))]
            points = [DigitPoint(i + 1, point_name, i, 0, 1, 271)
                      for i, point_name in enumerate((name + "-QH", name + "-QB", "51-QH"))]
            rows, _ = build_relations(devices, points)
            self.assertEqual([r["relation_suffix"] for r in rows], ["QH", "QB"])
            self.assertTrue(all(r["is_primary"] for r in rows))
            for bits, expected in (({0: 1, 1: 0}, 1), ({0: 0, 1: 1}, 2),
                                   ({0: 0, 1: 0}, 0), ({0: 1, 1: 1}, 1), ({0: 0}, -1)):
                self.assertEqual(_digit_replay_value("track", rows, bits), expected)

    def test_grouped_occupancy_and_unknown_bits(self):
        from map_digit_relation import build_relations, canonical_name
        from tyd_digit_parser import DigitPoint
        from signal_route_extractor import _digit_switch_occupancy
        devices = [dict(map_type="switch", map_code=str(n), map_name=str(n),
                        map_norm=canonical_name(str(n))) for n in (21, 25, 2)]
        points = [DigitPoint(1, "21-25-QH", 0, 0, 1, 271),
                  DigitPoint(2, "21-25-QB", 1, 0, 1, 271)]
        relations, _ = build_relations(devices, points)
        self.assertEqual({r["map_name"] for r in relations}, {"21", "25"})
        rows = [r for r in relations if r["map_name"] == "21"]
        for bits, expected in (({0: 1, 1: 0}, 1), ({0: 0, 1: 1}, 2),
                               ({0: 0, 1: 0}, 0), ({0: 1, 1: 1}, 1),
                               ({0: 0}, -1)):
            self.assertEqual(_digit_switch_occupancy(rows, bits), expected)

    def test_dg_occupancy_names_preserve_numeric_boundaries(self):
        from map_digit_relation import switch_numbers
        for name, expected in (("1DG-QB", {"1"}),
                               ("71-79DG-QH", {"71", "79"}),
                               ("73<71>DG-QB", {"73", "71"}),
                               ("1/3-L", {"1", "3"}),
                               ("1G-QB", set())):
            self.assertEqual(switch_numbers(name), expected)
