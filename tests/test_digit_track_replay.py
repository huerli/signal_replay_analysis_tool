"""Digit track indications must agree across full snapshots and delta packets."""

from argparse import Namespace
import csv
import json
from pathlib import Path
import sqlite3
import struct
import tempfile
import unittest

from signal_route_extractor import analyze


class DigitTrackReplayTests(unittest.TestCase):
    def replay(self, source, names, lines, *, switches=(), condll_text=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            digit = root / 'Digit.ini'
            digit.write_text('[开关量]\n' + '\n'.join(
                f'{i + 1}={name},{100 + i},0,1,271'
                for i, name in enumerate(names)), encoding='utf-8')
            if condll_text is not None:
                (root / 'CONDLL.ini').write_text(condll_text, encoding='utf-8')
            map_path = root / 'station.map'
            with sqlite3.connect(map_path) as conn:
                conn.execute('CREATE TABLE t_station (code TEXT,name TEXT)')
                conn.execute("INSERT INTO t_station VALUES ('162643500','测试站')")
                for kind in ('signal', 'switch', 'track_circuit'):
                    conn.execute(f'CREATE TABLE t_{kind}_comm (code TEXT,name TEXT,stcode TEXT)')
                conn.execute("INSERT INTO t_track_circuit_comm VALUES ('1626435001200007','IIG','162643500')")
                conn.executemany('INSERT INTO t_switch_comm VALUES (?,?,?)',
                                 [(f'162643500w{name}', name, '162643500') for name in switches])
            log = root / 'signals.log'
            log.write_text('\n'.join(lines), encoding='utf-8')
            output = root / 'out'
            analyze(Namespace(
                raw_signal_config=str(digit), logs=[str(log)], signal_source=source,
                raw_signal_full_only=False, map=str(map_path), station_code=['1626435'],
                output_dir=str(output), mapcode_dir=str(root / 'mapcode'),
            ))
            with (output / 'frame_state_maps.csv').open(encoding='utf-8-sig') as f:
                frames = list(csv.DictReader(f))
                states = [json.loads(row['rail_value_map'])['IIG'] for row in frames]
                occupancy = [json.loads(row['switch_occupy_map']) for row in frames]
            with (output / 'track_events.csv').open(encoding='utf-8-sig') as f:
                events = list(csv.DictReader(f))
            with (output / 'full_signal_by_time.csv').open(encoding='utf-8-sig') as f:
                matrix = list(csv.reader(f))
        return states, events, matrix, occupancy

    def test_delta_updates_red_white_and_clear_then_short_full_becomes_unknown(self):
        lines = []
        packets = [
            (0x80, 2, b'\x00'),
            (0x81, 2, struct.pack('<HH', 0x8000, 0x8001)),
            (0x81, 1, struct.pack('<H', 0x0000)),
            (0x81, 1, struct.pack('<H', 0x0001)),
            (0x80, 1, b'\x00'),
        ]
        for i, (kind, count, payload) in enumerate(packets):
            raw = (b'\x8fJCSYSX\x00\x00\xe0\x17' + bytes([kind])
                   + struct.pack('<HI', count, 1793168192 + i) + payload
                   + struct.pack('<I', i) + b'\xff')
            lines.append(f'2026-10-28 14:11:{i:02d}.000 whole_pack_hex:{raw.hex(" ")}')
        states, events, matrix, _ = self.replay('whole_pack_hex', ['IIG-H', 'IIG-B'], lines)
        self.assertEqual(states, [0, 1, 2, 0, -1])
        self.assertEqual([row['new_value'] for row in events], ['0', '1', '2', '0', '-1'])
        self.assertEqual(matrix[2][-1], '')  # The short full frame has no white bit.

    def test_record_snapshots_use_same_track_rules_and_preserve_missing_as_unknown(self):
        names = ['IIG-H', *[f'AUX{i}' for i in range(1, 8)], 'IIG-B']
        lines = [
            f'2026-10-28 14:11:{i:02d}.000 收到监测互联互通全量数据包:YSX,'
            f'time:{1793168192 + i},hex:{payload.hex(" ")}'
            for i, payload in enumerate((b'\x00\x00', b'\x01\x01', b'\x00\x01',
                                         b'\x00\x00', b'\x00'))
        ]
        states, events, matrix, _ = self.replay('record', names, lines)
        self.assertEqual(states, [0, 1, 2, 0, -1])
        self.assertEqual([row['new_state'] for row in events],
                         ['空闲/常态', '占用', '锁闭且空闲', '空闲/常态', '未知'])
        self.assertEqual(matrix[9][-1], '')

    def test_replay_uses_digit_occupancy_and_ignores_adjacent_condll(self):
        names = ['IIG-H', 'IIG-B', '1-5-QH', '1-5-QB']
        line = ('2026-10-28 14:11:00.000 收到监测互联互通全量数据包:YSX,'
                'time:1793168192,hex:08')
        # This sidecar would reverse the red/white sources; it must be ignored.
        conflicting = ('[道岔]\n1=0,5,5-L;0;0,5-U;0;1,'
                       'white-as-red;0;103,red-as-white;0;102\n')
        for sidecar in (None, conflicting, '[逻辑开关量]\n1=invalid,not-an-integer,x,x\n'):
            with self.subTest(sidecar=sidecar):
                states, _, _, occupancy = self.replay(
                    'record', names, [line], switches=('1', '5'), condll_text=sidecar)
                self.assertEqual(states, [0])
                self.assertEqual(occupancy, [{'1': 2, '5': 2}])

    def test_missing_digit_occupancy_remains_unknown_without_condll_fallback(self):
        names = ['IIG-H', 'IIG-B', '5-L']
        line = ('2026-10-28 14:11:00.000 收到监测互联互通全量数据包:YSX,'
                'time:1793168192,hex:04')
        _, _, _, occupancy = self.replay('record', names, [line], switches=('5',))
        self.assertEqual(occupancy, [{'5': -1}])


if __name__ == '__main__':
    unittest.main()
