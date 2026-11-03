#!/usr/bin/env python3
"""Synthetic Rust/Python replay comparison; never reads business logs or services."""
import argparse
from datetime import datetime, timedelta
import json
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts" / "reference"))
from raw_signal_decode import build_data  # noqa: E402


def config():
    return {'stationName': '合成测试站', 'stationCode': '162644703', 'sourceStaCode': 'JWD',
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


def packet(full, payload, count, sequence):
    return (b'\x8fJCSJWD\x00\x00\xe0\x17' + bytes([0x80 if full else 0x81])
            + struct.pack('<HI', count, 1792459350 + sequence) + payload
            + struct.pack('<I', sequence) + b'\xff')


def compare(binary, root, source, full_only=False):
    log = root / f'{source}.log'
    reference = build_data(log, root/'config.json', source_format=source, full_only=full_only)
    output = root / f'{source}-{full_only}'
    command = [str(binary), '--log', str(log), '--raw-signal-config', str(root/'config.json'),
               '--signal-source', source, '--output-dir', str(output)]
    if full_only:
        command.append('--raw-signal-full-only')
    subprocess.run(command, capture_output=True, text=True, check=True)
    rust = json.loads((output/'replay.json').read_text())
    assert len(rust['frames']) == len(reference['frames']), (source, 'frame count')
    for index, (old, new) in enumerate(zip(reference['frames'], rust['frames'])):
        for device, expected in zip(reference['devices'], old['states']):
            key = f'{device["kind"]}:{device["name"]}'
            actual = new['states'][key]
            for field in ('code', 'quality', 'conflict'):
                assert actual[field] == expected[field], (source, index, key, field, expected, actual)
    return len(rust['frames'])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', type=Path, default=ROOT/'rust/target/debug/signal-route-analyzer')
    args = parser.parse_args()
    binary = args.binary.resolve()
    with tempfile.TemporaryDirectory(prefix='signal-rust-compat-') as directory:
        root = Path(directory)
        (root/'config.json').write_text(json.dumps(config()), encoding='utf-8')
        start = datetime(2026, 10, 20, 12)
        records = []
        for i in range(256):
            time = (start+timedelta(seconds=i)).strftime('%Y-%m-%d %H:%M:%S')
            records.append(f'{time} 收到监测互联互通全量数据包:JWD,time:{1792459350+i},hex:{i:02x}')
        (root/'record.log').write_text('\n'.join(records), encoding='utf-8')
        rng = random.Random(7731)
        messages = []
        for i in range(1, 161):
            full = i == 1 or i % 7 == 0
            payload = bytes([rng.randrange(256)]) if full else struct.pack('<H', rng.randrange(8) | (rng.randrange(2)<<15))
            raw = packet(full, payload, 8 if full else 1, i)
            time = (start+timedelta(seconds=i)).strftime('%Y-%m-%d %H:%M:%S')
            messages.append(f'{time} whole_pack_hex:{raw.hex(" ")}')
        (root/'whole_pack_hex.log').write_text('\n'.join(messages), encoding='utf-8')
        frames = compare(binary, root, 'record') + compare(binary, root, 'whole_pack_hex') + compare(binary, root, 'whole_pack_hex', True)
        print(f'Rust/Python compatibility: {frames} frames × 3 devices × code/quality/conflict matched')

if __name__ == '__main__':
    main()
