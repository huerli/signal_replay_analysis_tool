"""Read explicit CSM switch occupancy references and their logic operands."""
from pathlib import Path


def load_switch_config(digit_path, points):
    path = Path(digit_path)
    stem = path.stem
    prefix = stem[:-5] if stem.lower().endswith('digit') else stem
    siblings = {p.name.casefold(): p for p in path.parent.iterdir() if p.is_file()}
    candidates = [siblings[name.casefold()] for name in (prefix + 'CONDLL.ini', 'CONDLL.ini')
                  if name.casefold() in siblings]
    if not candidates:
        return None
    raw = candidates[0].read_bytes()
    try:
        text = raw.decode('utf-8-sig')
    except UnicodeDecodeError:
        text = raw.decode('gb18030')
    logic, switches = {}, {}
    section = ''
    for line in text.splitlines():
        line = line.strip()
        if line.startswith('['):
            section = line
        if '=' not in line or section not in ('[逻辑开关量]', '[道岔]'):
            continue
        key, body = line.split('=', 1)
        if not key.strip().isdigit():
            continue
        cells = body.split(',')
        if section == '[逻辑开关量]' and len(cells) >= 4:
            refs = [cell.split(';') for cell in cells[3:] if ';' in cell]
            refs = [ref for ref in refs if len(ref) == 4 and ref[0].strip() and ref[3] != '65535']
            logic[int(key) - 1] = (int(cells[1]), refs)
        elif section == '[道岔]' and len(cells) >= 6:
            switches[cells[1].strip()] = (cells[2].split(';')[0],
                                         cells[4].split(';'), cells[5].split(';'))
    return switches, logic, {p.ad: i for i, p in enumerate(points)}, {
        p.name: [i for i, item in enumerate(points) if item.name == p.name]
        for p in points if p.unit == 1000
    }


def configured_occupancy(config, name, states):
    from map_digit_relation import switch_numbers
    switches, logic, positions, derived = config
    record = switches.get(name)
    if record is None:
        candidates = [row for row in switches.values() if name in switch_numbers(row[0])]
        # A grouped switch can share the explicitly configured track indication.
        matching = [row for row in candidates if name in switch_numbers(row[1][0])]
        if matching:
            candidates = matching
        refs = {(tuple(row[1]), tuple(row[2])) for row in candidates}
        if len(refs) != 1:
            return -1
        first, second = next(iter(refs))
    else:
        _, first, second = record

    def evaluate(ref, nested=False, seen=frozenset()):
        if len(ref) == 3:
            _, is_logic, address = ref
            invert = 0
        elif len(ref) == 4:
            _, invert, is_logic, address = ref
            invert = int(invert)
        else:
            raise ValueError('invalid reference')
        address = int(address)
        if int(is_logic):
            named = derived.get(ref[0], [])
            if len(named) == 1 and named[0] in states:
                value = states[named[0]]
                return value if nested else value ^ invert
            if address in seen:
                raise ValueError('cyclic logic')
            operation, children = logic[address]
            values = [evaluate(child, True, seen | {address}) for child in children]
            if not values or operation not in (0, 1, 2, 3):
                raise ValueError('unsupported logic')
            if operation == 0:
                value = values[0]
            elif operation == 1:
                value = int(all(values))
            elif operation == 2:
                value = int(any(values))
            else:
                value = 0
                for bit in values:
                    value ^= bit
            return value if nested else value ^ invert
        return states[positions[address]] ^ invert

    try:
        pair = evaluate(first), evaluate(second)
    except (KeyError, ValueError, TypeError):
        return -1
    return {(0, 0): 0, (1, 0): 1, (0, 1): 2, (1, 1): 1}.get(pair, -1)
