#!/usr/bin/env python3
"""Replay CL01 interconnection raw logs against a supplied TDCS code map.

No network or third party dependencies. Point numbers are zero based and bits
are LSB first, as in the producer's ClSignalMessageDecode/ClSignalUtil Java code.
Integrity numbers are sequence counters, not checksums. Sequence gaps are recorded for audit but do not invalidate cached states.
"""
from __future__ import annotations

import argparse
import csv
from collections import Counter
from collections.abc import Iterable
from datetime import datetime
import json
from pathlib import Path
import re
import struct
from zoneinfo import ZoneInfo

from interop_record import decode_record_log, is_record_log

SIGNAL_SUFFIX_CODES = {
    "H": 1, "L": 2, "LL": 2, "B": 3, "A": 4, "U": 5, "UU": 6,
    "USU": 7, "HS": 8, "BR": 8, "BS": 9, "LS": 10, "US": 11,
    "LU": 12, "HB": 13,
}


def digit_signal_aspect_code(suffix: str, function_type=0, attach=0) -> int | None:
    """A standalone shunting signal's closed H indication is a blue lamp."""
    code = SIGNAL_SUFFIX_CODES.get(suffix)
    if code == 1 and str(function_type) == "5" and str(attach) != "1":
        return 4
    return code


SIGNAL_ASPECT_LABELS = {
    -1: "未知/数据不完整", 1: "红灯·关闭", 2: "绿灯·开放", 3: "白灯·开放",
    4: "蓝灯·关闭", 5: "黄灯", 6: "双黄", 7: "黄闪黄", 8: "红闪/调车蓝闪",
    9: "白闪", 10: "绿闪", 11: "黄闪", 12: "绿黄", 13: "红白", 14: "关闭",
}
SIGNAL_ASPECT_COLORS = {
    1: "#ff0000", 2: "#99ff33", 3: "#ffffff", 4: "#0000ff", 5: "#ffff00",
    6: "#ffff00", 7: "#ffff00", 8: "#ff0000", 9: "#ffffff", 10: "#99ff33",
    11: "#ffff00", 12: "#99ff33", 13: "#ff0000", 14: "#404040",
}

LOCAL_ZONE = ZoneInfo("Asia/Shanghai")
COLORS = {
    "signal": {1: ("红灯·关闭", "#fb535b"), 2: ("绿灯·开放", "#69e38d"),
               3: ("白灯·开放", "#f4f6fb"), 4: ("蓝灯·关闭", "#5a96ff")},
    "switch": {2: ("定位", "#69e38d"), 3: ("反位", "#ffd264"),
               4: ("转换中/四开", "#fb535b")},
    "track": {0: ("空闲", "#596f8c"), 1: ("红光带·占用", "#fb535b"),
              2: ("白光带·锁闭", "#f4f6fb")},
}


COLORS["signal"].update({code: (label, SIGNAL_ASPECT_COLORS[code])
                         for code, label in SIGNAL_ASPECT_LABELS.items() if code in SIGNAL_ASPECT_COLORS})

def decode_packet(raw: bytes, *, allow_full_padding: bool = False) -> dict:
    """Decode one whole_pack_hex value, rejecting truncation/extra bytes."""
    if len(raw) < 23 or raw[0] != 0x8F:
        raise ValueError("报文头错误或报文不足23字节")
    if raw[7] != 0 or raw[8] != 0 or raw[9] != 0xE0:
        raise ValueError("不支持的数据命令/压缩/版本")
    offset = 10
    if raw[offset:offset + 2] == b"\x40\x06":
        raise ValueError("长龙双比特自定义协议40 06不能按互通单比特协议解释")
    if raw[offset] != 0x17 or raw[offset + 1] not in (0x80, 0x81):
        raise ValueError("不是17/80或17/81开关量报文")
    kind = "full" if raw[offset + 1] == 0x80 else "change"
    count, epoch = struct.unpack_from("<HI", raw, offset + 2)
    payload_len = (count + 7) // 8 if kind == "full" else count * 2
    payload_start = offset + 8
    expected = payload_start + payload_len + 5
    padding_bytes = 0
    if allow_full_padding and kind == "full" and len(raw) == expected + 1 and raw[-6] == 0:
        padding_bytes = 1
    if len(raw) != expected + padding_bytes:
        raise ValueError(f"长度不符: 声明{count}路/条，应{expected}字节，实有{len(raw)}字节")
    if raw[-1] != 0xFF:
        raise ValueError("结尾标识不是ff")
    payload = raw[payload_start:payload_start + payload_len]
    changes = []
    if kind == "change":
        for (word,) in struct.iter_unpack("<H", payload):
            changes.append((word & 0x7FFF, word >> 15))
    return {"kind": kind, "count": count, "epoch": epoch,
            "declaredCount": count, "countSource": "protocol", "sourceFormat": "whole_pack_hex",
            "sequence": struct.unpack_from("<I", raw, len(raw) - 5)[0],
            "sourceCode": raw[4:7].decode("ascii"),
            "targetCode": raw[1:4].decode("ascii"),
            "payload": payload, "changes": changes, "paddingBytes": padding_bytes}


def _ref(text: str, light=False) -> dict:
    values = text.split(";")
    if len(values) != 4:
        raise ValueError(f"码位配置不合法: {text}")
    name, first, second, ad = values
    return {"name": name, "code": int(first) if light else None,
            "isLogic": int(second) if light else int(first),
            "invertBit": 0 if light else int(second), "adNum": int(ad)}


def parse_config(path: str | Path) -> tuple[dict, list[dict], dict[int, dict]]:
    config = json.loads(Path(path).read_text(encoding="utf-8-sig"))
    table = config["codeMapData"]
    if isinstance(table, str):
        table = json.loads(table)
    signal_metadata = table.get("signalMetadata") or {}
    logic = {int(item["logicIndex"]): item for item in table.get("logicList", [])}
    for item in logic.values():
        if int(item["operaType"]) not in (0, 1, 2, 3):
            raise ValueError("此工具只支持已验证的逻辑操作0/1/2/3；Java的4/5实现有异常，不能猜测")
    devices = []
    for key, kind in (("lightList", "signal"), ("switchList", "switch"), ("railwayList", "track")):
        for entry in table.get(key, []):
            cells = entry.split(",")
            device = {"id": f"{kind}:{cells[0]}", "kind": kind, "name": cells[0], "default": int(cells[1])}
            if kind != "track":
                device["refs"] = [_ref(text, light=True) for text in cells[2:]]
                if kind == "signal" and config.get("mappingOnly"):
                    metadata = signal_metadata.get(device["name"], {})
                    device["refs"] = [
                        {**ref, "code": digit_signal_aspect_code(
                            ref["name"].rsplit("-", 1)[-1],
                            metadata.get("functionType", 0), metadata.get("attach", 0))}
                        for ref in device["refs"]
                        if ref["name"].rsplit("-", 1)[-1] in SIGNAL_SUFFIX_CODES
                    ]
                    device["default"] = None
            else:
                red_op, red_count, red_code, white_op, white_count, white_code = map(int, cells[2:8])
                if red_op not in (0, 2) or white_op not in (0, 2):
                    raise ValueError(f"未支持的区段运算: {entry}")
                refs = [_ref(text) for text in cells[8:]]
                if len(refs) != red_count + white_count:
                    raise ValueError(f"区段引用个数不符: {entry}")
                device.update(redRefs=refs[:red_count], whiteRefs=refs[red_count:],
                              redCode=red_code, whiteCode=white_code, redOp=red_op, whiteOp=white_op,
                              refs=refs)
            devices.append(device)

    def leaves(ref: dict, seen=frozenset()) -> set[int]:
        if not int(ref["isLogic"]):
            return {int(ref["adNum"])}
        index = int(ref["adNum"])
        if index in seen or index not in logic:
            raise ValueError(f"逻辑引用循环或不存在: {index}")
        return set().union(*(leaves(child, seen | {index}) for child in logic[index]["vals"]))
    for device in devices:
        device["points"] = sorted(set().union(*(leaves(ref) for ref in device["refs"])))
    station = {"name": config["stationName"], "code": str(config["stationCode"]),
               "sourceCode": config["sourceStaCode"], "sourceCompanyCode": config.get("sourceCompanyCode")}
    return station, devices, logic


def _logic_value(index: int, bits: dict[int, int], logic: dict[int, dict]) -> int:
    item = logic[index]
    values = [_ref_value(ref, bits, logic, nested=True) for ref in item["vals"]]
    op = int(item["operaType"])
    if not values:
        raise ValueError(f"空逻辑: {index}")
    if op == 0:
        return values[0]
    if op == 1:
        return int(all(values))
    if op == 2:
        return int(any(values))
    result = 0
    for value in values:
        result ^= value
    return result


def _ref_value(ref: dict, bits: dict[int, int], logic: dict[int, dict], nested=False) -> int:
    if int(ref["isLogic"]):
        value = _logic_value(int(ref["adNum"]), bits, logic)
        # Java ignores a nested logical operand's invertBit; top-level track
        # references apply their invertBit after getLogicDigitValue returns.
        return value if nested else value ^ int(ref.get("invertBit", 0))
    return bits[int(ref["adNum"])] ^ int(ref.get("invertBit", 0))


def map_device(device: dict, bits: dict[int, int], logic: dict[int, dict], baseline: bool = True) -> dict:
    values = [bits.get(point) for point in device["points"]]
    if not baseline or any(value is None for value in values):
        return {"code": None, "label": "未知/数据不完整", "color": "#64748b",
                "quality": "unknown", "reason": "missingBits", "bits": values, "conflict": False}
    flags = [_ref_value(ref, bits, logic) for ref in device["refs"]]
    code = device["default"]
    if device["kind"] == "track":
        red_count = len(device["redRefs"])
        red, white = any(flags[:red_count]), any(flags[red_count:])
        if red:
            code = device["redCode"]
        elif white:
            code = device["whiteCode"]
        conflict = red and white
    else:
        for ref, flag in zip(device["refs"], flags):
            if flag:
                code = ref["code"]
                break
        conflict = len({ref["code"] for ref, flag in zip(device["refs"], flags) if flag}) > 1
    if code is None:
        return {"code": None, "label": "未知/无有效灯位", "color": "#64748b",
                "quality": "unknown", "reason": "noActiveAspect" if device["refs"] else "noAspectMapping",
                "bits": values, "conflict": bool(conflict)}
    label, color = COLORS[device["kind"]].get(code, (f"状态{code}", "#fbbf24"))
    active_refs = []
    for index, (ref, flag) in enumerate(zip(device["refs"], flags)):
        if not flag:
            continue
        ref_code = ref.get("code")
        if device["kind"] == "track":
            ref_code = device["redCode"] if index < len(device["redRefs"]) else device["whiteCode"]
        active_refs.append({
            "name": ref["name"], "point": ref["adNum"], "isLogic": ref["isLogic"],
            "code": ref_code, "value": flag,
            "label": COLORS[device["kind"]].get(ref_code, ("", ""))[0],
        })
    return {"code": code, "label": label, "color": color, "quality": "known", "bits": values,
            "conflict": bool(conflict), "activeRefs": active_refs}


def raw_state_map_value(device: dict, state: dict) -> int:
    """Return the integer stored in frame_state_maps.csv for one device.

    The legacy map renderer has no JSON null state. Use explicit sentinels so
    an incomplete packet is never presented as a plausible default device
    state: -1 for signal/switch and 4 for the map's gray track state.
    """
    code = state.get("code")
    if state.get("quality") != "known" or code is None:
        return -1 if device["kind"] in ("signal", "switch") else 4
    return int(code)


def load_snapshot_digit_points(config_path: str | Path, devices: list[dict]) -> list[dict]:
    """Use full Digit metadata only when its ordered names agree with this map."""
    path = Path(config_path)
    config = json.loads(path.read_text(encoding="utf-8-sig"))
    if not config.get("mappingOnly"):
        return []
    candidates = []
    if isinstance(config.get("digitPoints"), list):
        candidates.append(config["digitPoints"])
    for candidate in (path.parent / "digit_points.csv", path.parent.parent / "digit_points.csv"):
        if candidate.is_file():
            with candidate.open(encoding="utf-8-sig", newline="") as handle:
                candidates.append(list(csv.DictReader(handle)))
    refs = [ref for device in devices for ref in device.get("refs", []) if not ref["isLogic"]]
    for rows in candidates:
        if not rows or not refs:
            continue
        if all(0 <= ref["adNum"] < len(rows)
               and rows[ref["adNum"]].get("name") == ref["name"] for ref in refs):
            return rows
    return []


def export_full_signal_matrix(data: dict, path: str | Path) -> None:
    """Export every declared full-packet bit, retaining known JSON leaf names."""
    frames = sorted(
        (frame for frame in data["frames"] if frame["kind"] == "full"),
        key=lambda frame: (frame["logTime"] or frame["time"], frame["logLine"]),
    )
    labels = [frame["logTime"] or frame["time"] for frame in frames]
    counts = Counter(labels)
    labels = [
        f"{label} [frame={index + 1}]" if counts[label] > 1 else label
        for index, label in enumerate(labels)
    ]
    refs_by_bit: dict[int, list[dict]] = {}
    for device in data["devices"]:
        for ref in device.get("refs", []):
            if not ref["isLogic"]:
                refs_by_bit.setdefault(ref["adNum"], []).append(ref)
    payloads = [bytes.fromhex(frame["fullHex"]) for frame in frames]
    digit_points = data.get("digitPoints", [])
    output = Path(path)
    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open("w", encoding="utf-8-sig", newline="") as handle:
        writer = csv.writer(handle)
        writer.writerow(["index", "name", "ad", "point_type", "inverted", "unit", *labels])
        for bit in range(max((frame["count"] for frame in frames), default=0)):
            refs = refs_by_bit.get(bit, [])
            names = list(dict.fromkeys(ref["name"] for ref in refs))
            inversions = {ref["invertBit"] for ref in refs}
            values = [
                (payload[bit // 8] >> (bit % 8)) & 1
                if bit < min(frame["count"], len(payload) * 8) else ""
                for frame, payload in zip(frames, payloads)
            ]
            # JSON references identify packet bits, not original Digit AD values.
            if bit < len(digit_points):
                point = digit_points[bit]
                metadata = [point.get(key, "") for key in
                            ("index", "name", "ad", "point_type", "inverted", "unit")]
            else:
                metadata = [bit + 1, ";".join(names), bit, "",
                            next(iter(inversions)) if len(inversions) == 1 else "", ""]
            writer.writerow([*metadata, *values])


def build_data(log_paths: str | Path | Iterable[str | Path], config_path: str | Path, *, full_only: bool = False, source_format: str = "auto") -> dict:
    """Decode one or more raw logs and merge them in report-time order."""
    if source_format not in ("auto", "whole_pack_hex", "record"):
        raise ValueError(f"不支持的原始信号来源: {source_format}")
    station, devices, logic = parse_config(config_path)
    if isinstance(log_paths, (str, Path)):
        sources = [Path(log_paths)]
    else:
        sources = [Path(path) for path in log_paths]
    if not sources:
        raise ValueError("至少需要一份原始信号日志")
    missing = [str(path) for path in sources if not path.is_file()]
    if missing:
        raise ValueError("原始信号日志不存在: " + ", ".join(missing))
    packets, seen, issues, discarded = [], {}, [], []
    counts = Counter()
    sequential_line = 0
    for source_index, source_path in enumerate(sources):
        with source_path.open("r", encoding="utf-8-sig", errors="replace") as source:
            for source_line, line in enumerate(source, 1):
                sequential_line += 1
                is_record = is_record_log(line)
                if "whole_pack_hex:" not in line and not is_record:
                    continue
                if source_format != "auto" and source_format != ("record" if is_record else "whole_pack_hex"):
                    continue
                counts["rawRecords"] += 1
                log_time_match = re.search(
                    r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?:\.\d+)?", line
                )
                log_time = log_time_match.group(0) if log_time_match else ""
                endpoint_match = re.search(
                    r"(\d{1,3}(?:\.\d{1,3}){3}):(\d{1,5})", line
                )
                source_ip = endpoint_match.group(1) if endpoint_match else ""
                source_port = endpoint_match.group(2) if endpoint_match else ""
                match = re.search(r"whole_pack_hex:\s*((?:[0-9a-fA-F]{2}(?:\s+|$))+)", line) if not is_record else None
                if not match and not is_record:
                    raw_text = line.split("whole_pack_hex:", 1)[1].strip()
                    issues.append({
                        "line": sequential_line, "file": str(source_path),
                        "sourceLine": source_line, "type": "malformed",
                        "logTime": log_time, "sourceIp": source_ip,
                        "sourcePort": source_port,
                        "message": "未找到完整十六进制数据",
                    })
                    discarded.append({
                        "type": "malformed",
                        "logTime": log_time,
                        "file": str(source_path),
                        "sourceLine": source_line,
                        "sourceIp": source_ip,
                        "sourcePort": source_port,
                        "wholeHex": raw_text,
                        "keptWholeHex": "",
                        "keptFile": "",
                        "keptSourceLine": "",
                        "reason": "未找到完整十六进制数据",
                    })
                    counts["invalidRecords"] += 1
                    continue
                raw_text = line.rsplit("hex:", 1)[-1].strip() if is_record else " ".join(match.group(1).split()).upper()
                try:
                    if is_record:
                        packet = decode_record_log(line)
                        raw = packet["payload"]
                        raw_text = raw.hex(" ").upper()
                    else:
                        raw = bytes.fromhex(raw_text)
                        packet = decode_packet(raw, allow_full_padding=True)
                    if packet["sourceCode"] != station["sourceCode"]:
                        raise ValueError(
                            f"源站{packet['sourceCode']}不符合配置{station['sourceCode']}"
                        )
                except (ValueError, UnicodeDecodeError, struct.error) as error:
                    issues.append({
                        "line": sequential_line, "file": str(source_path),
                        "sourceLine": source_line, "type": "invalid",
                        "logTime": log_time, "sourceIp": source_ip,
                        "sourcePort": source_port, "message": str(error),
                    })
                    discarded.append({
                        "type": "invalid", "logTime": log_time,
                        "file": str(source_path), "sourceLine": source_line,
                        "sourceIp": source_ip, "sourcePort": source_port,
                        "wholeHex": raw_text, "keptWholeHex": "",
                        "keptFile": "", "keptSourceLine": "", "reason": str(error),
                    })
                    counts["invalidRecords"] += 1
                    continue
                # Equal bitmaps at later times are legitimate full snapshots.
                identity = ("record", packet["sourceCode"], packet["epoch"], log_time, raw) if is_record else raw
                if identity in seen:
                    counts["duplicateRecords"] += 1
                    kept = seen[identity]
                    discarded.append({
                        "type": "exactDuplicate",
                        "logTime": log_time,
                        "file": str(source_path),
                        "sourceLine": source_line,
                        "sourceIp": source_ip,
                        "sourcePort": source_port,
                        "wholeHex": raw_text,
                        "keptWholeHex": kept["wholeHex"],
                        "keptFile": kept["file"],
                        "keptSourceLine": kept["sourceLine"],
                        "keptIp": kept.get("sourceIp", ""),
                        "keptPort": kept.get("sourcePort", ""),
                        "sequence": kept.get("sequence", ""),
                        "reason": "与先前收到的报文逐字节完全相同",
                    })
                    continue
                seen[identity] = {
                    "file": str(source_path),
                    "sourceLine": source_line,
                    "sourceIp": source_ip,
                    "sourcePort": source_port,
                    "wholeHex": raw_text,
                }
                packet.update(
                    logLine=sequential_line,
                    sourceIndex=source_index,
                    sourceFile=str(source_path),
                    sourceLine=source_line,
                    sourceIp=source_ip,
                    sourcePort=source_port,
                )
                seen[identity].update({
                    "sequence": packet["sequence"],
                    "kind": packet["kind"],
                    "count": packet["count"],
                    "epoch": packet["epoch"],
                })
                packet["wholeHex"] = raw_text
                packet["logTime"] = log_time or datetime.fromtimestamp(packet["epoch"], LOCAL_ZONE).strftime("%Y-%m-%d %H:%M:%S")
                packets.append(packet)
    if source_format != "auto" and not packets:
        raise ValueError(f"日志中未发现所选信号来源 {source_format} 的有效报文，请检查来源选择和日志内容")
    # One receiver logs the original 1196-bit frame; the other sometimes logs
    # an extended 1240-bit copy with one extra zero byte. Collapse ONLY when
    # time, integrity number, header and every bit of the shorter frame agree.
    # Preserve distinct variants as evidence rather than mistaking them for
    # a counter reset or injecting receiver-added bits into the replay.
    groups = {}
    for packet in packets:
        key = (packet["sourceCode"], packet["targetCode"], packet["kind"], packet["epoch"], packet["sequence"])
        if packet["sourceFormat"] == "record":
            key += (packet["logLine"],)
        groups.setdefault(key, []).append(packet)
    packets = []
    for group in groups.values():
        primary = min(group, key=lambda packet: (packet["count"], packet["logLine"]))
        packets.append(primary)
        for alternate in group:
            if alternate is primary:
                continue
            matches = (primary["kind"] == "full" and alternate["count"] > primary["count"]
                       and all(((primary["payload"][point // 8] ^ alternate["payload"][point // 8]) >> (point % 8)) & 1 == 0
                               for point in range(primary["count"])))
            if matches:
                counts["receiverVariantRecords"] += 1
                issues.append({"line": alternate["logLine"], "type": "receiverVariant", "sequence": alternate["sequence"],
                               "logTime": alternate["logTime"],
                               "file": alternate["sourceFile"], "sourceLine": alternate["sourceLine"],
                               "sourceIp": alternate["sourceIp"], "sourcePort": alternate["sourcePort"],
                               "message": f"同时间同编号扩展副本{alternate['count']}路（额外填充{alternate['paddingBytes']}字节），原{primary['count']}路逐位一致；采用原帧"})
                discarded.append({
                    "type": "receiverVariant",
                    "logTime": alternate["logTime"],
                    "file": alternate["sourceFile"],
                    "sourceLine": alternate["sourceLine"],
                    "sourceIp": alternate["sourceIp"],
                    "sourcePort": alternate["sourcePort"],
                    "sequence": alternate["sequence"],
                    "wholeHex": alternate["wholeHex"],
                    "keptWholeHex": primary["wholeHex"],
                    "keptFile": primary["sourceFile"],
                    "keptSourceLine": primary["sourceLine"],
                    "keptIp": primary["sourceIp"],
                    "keptPort": primary["sourcePort"],
                    "reason": (
                        f"接收端扩展副本声明{alternate['count']}路，"
                        f"有效原帧为{primary['count']}路且已逐位一致"
                    ),
                })
            else:
                packets.append(alternate)
        if primary["paddingBytes"]:
            issues.append({"line": primary["logLine"], "type": "padding", "sequence": primary["sequence"],
                           "logTime": primary["logTime"],
                           "file": primary["sourceFile"], "sourceLine": primary["sourceLine"],
                           "sourceIp": primary["sourceIp"], "sourcePort": primary["sourcePort"],
                           "message": "全量报文有额外零填充字节；仅解码声明路数"})
    packets.sort(key=lambda packet: (
        packet["epoch"], packet["sourceIndex"], packet["sourceLine"]
    ))
    # Decode every retained change packet independently of the replay mode.
    point_names = {}
    for device in devices:
        for ref in device["refs"]:
            if not ref["isLogic"]:
                point_names.setdefault(ref["adNum"], set()).add(ref["name"])
        for point in device["points"]:
            point_names.setdefault(point, set()).add(device["name"])
    change_events = []
    for packet in packets:
        for record_index, (point, value) in enumerate(packet["changes"], 1):
            change_events.append({
                "time": packet["logTime"],
                "packet_time": datetime.fromtimestamp(packet["epoch"], LOCAL_ZONE).strftime("%Y-%m-%d %H:%M:%S"),
                "source_ip": packet["sourceIp"], "source_port": packet["sourcePort"],
                "source_file": packet["sourceFile"], "source_line": packet["sourceLine"],
                "sequence": packet["sequence"], "record_index": record_index,
                "bit_position": point, "device_name": ",".join(sorted(point_names.get(point, []))),
                "raw_value": value,
                "state": "置位" if value else "复位",
            })
    frames, bits = [], {}
    baseline, previous, total_points = False, None, None
    previous_states = None
    for packet in packets:
        sequence, kind = packet["sequence"], packet["kind"]
        gap, missing = False, 0
        continuous_sequence = previous is not None and sequence is not None and sequence == previous + 1
        if previous is not None and sequence is not None and sequence != previous + 1:
            gap = True
            if sequence > previous + 1:
                missing = sequence - previous - 1
                counts["missingPackets"] += missing
                counts["gapEvents"] += 1
                message = f"完整性编号{previous}→{sequence}，缺{missing}包"
            else:
                counts["sequenceResetEvents"] += 1
                message = f"完整性编号回退/重复{previous}→{sequence}，保留累计状态"
            issues.append({
                "line": packet["logLine"], "type": "gap", "sequence": sequence,
                "logTime": packet["logTime"], "file": packet["sourceFile"],
                "sourceLine": packet["sourceLine"], "sourceIp": packet["sourceIp"],
                "sourcePort": packet["sourcePort"], "message": message,
            })
        previous = sequence
        if full_only and kind != "full":
            counts["skippedChangeFrames"] += 1
            continue
        if kind == "full":
            if packet["sourceFormat"] == "record":
                counts["recordFrames"] += 1
            new_bits = {point: (packet["payload"][point // 8] >> (point % 8)) & 1 for point in range(packet["count"])}
            if baseline and continuous_sequence and not full_only:
                mismatches = [point for point, value in bits.items() if point in new_bits and new_bits[point] != value]
                if mismatches:
                    counts["fullMismatchEvents"] += 1
                    issues.append({"line": packet["logLine"], "type": "fullMismatch",
                                   "sequence": sequence, "logTime": packet["logTime"],
                                   "file": packet["sourceFile"], "sourceLine": packet["sourceLine"],
                                   "sourceIp": packet["sourceIp"], "sourcePort": packet["sourcePort"],
                                   "points": mismatches, "message": f"全量包与连续编号累计状态有{len(mismatches)}个码位差异；以全量为准"})
            bits = new_bits
            total_points, baseline = packet["count"], True
            counts["fullFrames"] += 1
        else:
            counts["changeFrames"] += 1
            for point, value in packet["changes"]:
                if total_points is not None and point >= total_points:
                    counts["outOfRangeChanges"] += 1
                    issues.append({"line": packet["logLine"], "type": "outOfRange",
                                   "point": point, "logTime": packet["logTime"],
                                   "file": packet["sourceFile"], "sourceLine": packet["sourceLine"],
                                   "sourceIp": packet["sourceIp"], "sourcePort": packet["sourcePort"],
                                   "message": f"变化码位{point}超出全量路数{total_points}"})
                    continue
                bits[point] = value
        states = [map_device(device, bits, logic, baseline) for device in devices]
        changed = [] if previous_states is None else [index for index, (old, new) in enumerate(zip(previous_states, states))
                                                      if (old["code"], old["quality"], old["conflict"]) != (new["code"], new["quality"], new["conflict"])]
        counts["deviceTransitions"] += len(changed)
        counts["unknownFrames"] += int(any(state["quality"] == "unknown" for state in states))
        counts["conflictFrames"] += int(any(state["conflict"] for state in states))
        frame = {key: packet[key] for key in (
            "epoch", "sequence", "kind", "count", "logLine", "logTime",
            "sourceIp", "sourcePort",
            "sourceFormat", "countSource", "declaredCount",
        )}
        frame.update(time=datetime.fromtimestamp(packet["epoch"], LOCAL_ZONE).strftime("%Y-%m-%d %H:%M:%S"),
                     states=states, changed=changed, gap=gap, missingPackets=missing,
                     changes=packet["changes"], fullHex=packet["payload"].hex() if kind == "full" else None)
        frames.append(frame)
        previous_states = states
    offsets = sorted(packet["epoch"] - datetime.strptime(packet["logTime"], "%Y-%m-%d %H:%M:%S.%f" if "." in packet["logTime"] else "%Y-%m-%d %H:%M:%S").replace(tzinfo=LOCAL_ZONE).timestamp()
                     for packet in packets if packet["logTime"])
    summary = dict(counts)
    for key in ("rawRecords", "duplicateRecords", "receiverVariantRecords", "invalidRecords",
                "discardedMessages", "fullFrames", "changeFrames", "gapEvents",
                "missingPackets", "sequenceResetEvents", "fullMismatchEvents",
                "outOfRangeChanges", "unknownFrames", "conflictFrames",
                "deviceTransitions"):
        summary.setdefault(key, 0)
    summary["discardedMessages"] = len(discarded)
    summary["recordFrames"] = counts["recordFrames"]
    summary["recordCountNote"] = "Record路数按字节容量计算，末字节可能包含填充位；原始声明路数与完整性编号未知"
    summary.update(fullOnly=full_only, skippedChangeFrames=counts["skippedChangeFrames"], uniqueFrames=len(frames), deviceCounts=dict(Counter(device["kind"] for device in devices)),
                   pointCount=total_points, logicCount=len(logic), timezone="Asia/Shanghai",
                   inputFiles=[str(path) for path in sources],
                   firstTime=frames[0]["time"] if frames else None, lastTime=frames[-1]["time"] if frames else None,
                   firstLogTime=frames[0]["logTime"] if frames else None, lastLogTime=frames[-1]["logTime"] if frames else None,
                   reportClockOffsetSeconds={"min": round(offsets[0], 3), "median": round(offsets[len(offsets) // 2], 3), "max": round(offsets[-1], 3)} if offsets else None,
                   firstFullTime=next((frame["time"] for frame in frames if frame["kind"] == "full"), None),
                   firstFullLogTime=next((frame["logTime"] for frame in frames if frame["kind"] == "full"), None))
    return {"station": station, "devices": devices, "logic": list(logic.values()), "frames": frames,
            "digitPoints": load_snapshot_digit_points(config_path, devices),
            "summary": summary, "issues": issues, "discarded": discarded, "change_events": change_events,
            "method": "CL01互通17/80全量、17/81增量及Record全量位图；零基码位，字节内低位在前；Record按字节容量解码，实际声明路数与完整性编号未知，不做编号连续性核验；编号不连续仅记录、不清空累计状态；信号/道岔按配置首个命中，区段红光优先白光；完整性编号不是CRC。"}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", nargs="+")
    parser.add_argument("config")
    parser.add_argument("--output", "-o")
    parser.add_argument("--full-only", action="store_true", help="仅使用全量包回放")
    args = parser.parse_args()
    data = build_data(args.log, args.config, full_only=args.full_only)
    if args.output:
        Path(args.output).write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    print(json.dumps(data["summary"], ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
