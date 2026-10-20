"""Map raw 17/80,17/81 logs onto a read-only SQLite station plan."""
from pathlib import Path
import argparse
import json
import sqlite3
import struct
from raw_signal_decode import build_data


def geometry(blob):
    def read(pos):
        endian = '<' if blob[pos] == 1 else '>'
        typ = struct.unpack_from(endian+'I', blob, pos+1)[0]
        pos += 5
        dims = 3 if typ & 0x80000000 else 2
        if typ & 0x20000000:
            pos += 4
        typ &= 255
        def point(offset):
            xy = struct.unpack_from(endian+'d'*dims, blob, offset)
            return [round(xy[0], 3), round(-xy[1], 3)], offset+8*dims
        if typ == 1:
            p, pos = point(pos)
            return [[p]], pos
        if typ == 2:
            n = struct.unpack_from(endian+'I', blob, pos)[0]
            pos += 4
            line = []
            for _ in range(n):
                p, pos = point(pos)
                line.append(p)
            return [line], pos
        if typ in (4, 5, 7):
            n = struct.unpack_from(endian+'I', blob, pos)[0]
            pos += 4
            parts = []
            for _ in range(n):
                child, pos = read(pos)
                parts.extend(child)
            return parts, pos
        raise ValueError(f'Unsupported WKB {typ}')
    return read(0)[0] if blob else []


def load_map(path, station, devices):
    conn = sqlite3.connect(f'{Path(path).resolve().as_uri()}?mode=ro', uri=True)
    backgrounds = []
    features = []
    index = {(d['kind'], d['name']): i for i, d in enumerate(devices)}
    try:
        for kind, table in [('base','track'),('track','track_circuit'),('switch','switch'),('signal','signal')]:
            rows = conn.execute(f'SELECT c.code,c.name,g.geom FROM t_{table}_comm c JOIN t_{table}_graph g ON c.code=g.code WHERE c.stcode=?', (station,))
            for code, name, blob in rows:
                parts = geometry(blob)
                if not parts:
                    continue
                feature = {'kind':kind,'code':code,'name':name or '', 'parts':parts}
                if (kind, name) in index:
                    feature['device'] = index[(kind,name)]
                    features.append(feature)
                else:
                    backgrounds.append(feature)
    finally:
        conn.close()
    matched = {f['device'] for f in features}
    return {'background':backgrounds,'features':features,'matched':len(matched),
            'unmatched':[d['id'] for i,d in enumerate(devices) if i not in matched]}


def compact(data):
    palettes = [[] for _ in data['devices']]
    lookups = [{} for _ in palettes]
    frames = []
    for frame in data['frames']:
        packed = []
        for i, state in enumerate(frame['states']):
            key = json.dumps(state, ensure_ascii=False, sort_keys=True)
            if key not in lookups[i]:
                lookups[i][key] = len(palettes[i])
                palettes[i].append(state)
            packed.append(chr(65+lookups[i][key]))
        frames.append({'time':frame['time'],'epoch':frame['epoch'],'seq':frame['sequence'],
                       'kind':frame['kind'],'s':''.join(packed),'gap':frame['gap'],'received':frame['logTime']})
    data['frames'] = frames
    data['palettes'] = palettes
    return data


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--log',required=True)
    p.add_argument('--config',required=True)
    p.add_argument('--map',required=True)
    p.add_argument('--output',required=True)
    p.add_argument("--full-only", action="store_true", help="仅使用全量包回放")
    a=p.parse_args()
    data=build_data(Path(a.log),Path(a.config),full_only=a.full_only)
    if not data['frames']:
        raise ValueError('日志中没有可回放的有效报文')
    data['sources']={'log':str(Path(a.log).resolve()),'config':str(Path(a.config).resolve()),'map':str(Path(a.map).resolve())}
    data['map']=load_map(a.map,data['station']['code'],data['devices'])
    out=Path(a.output)
    out.parent.mkdir(parents=True,exist_ok=True)
    report={'station':data['station'],'summary':data['summary'],'mapping':{k:v for k,v in data['map'].items() if k not in ('background','features')},'issues':data['issues']}
    out.with_suffix('.report.json').write_text(json.dumps(report,ensure_ascii=False,indent=2),encoding='utf-8')
    data=compact(data)
    template=Path(__file__).with_name('templates').joinpath('raw_signal_map.html').read_text(encoding='utf-8')
    encoded=json.dumps(data,ensure_ascii=False,separators=(',',':')).replace('<','\\u003c')
    out.write_text(template.replace('/*__SIGNAL_DATA__*/',encoded),encoding='utf-8')
    print(json.dumps({k:v for k,v in report.items() if k!='issues'},ensure_ascii=False,indent=2))
    print(f'{out}: {out.stat().st_size} bytes')

if __name__=='__main__':
    main()
