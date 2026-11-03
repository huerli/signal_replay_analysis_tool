#!/usr/bin/env python3
"""Parse CL01 17/80 and 17/81 switch packets using a CSM Digit INI."""

from __future__ import annotations

import argparse
import csv
from collections import Counter
from dataclasses import asdict, dataclass
from datetime import datetime
import json
from pathlib import Path
import re
from typing import Any, Iterable
from zoneinfo import ZoneInfo

from interop_record import decode_record_log, is_record_log


LOCAL_ZONE = ZoneInfo("Asia/Shanghai")
DIGIT_RE = re.compile(
    r"^\s*(\d+)\s*=(.+?),\s*(-?\d+)\s*,\s*(-?\d+)\s*,\s*(-?\d+)\s*,\s*(-?\d+)\s*,?\s*$"
)
HEX_RE = re.compile(
    r"whole_pack_hex:\s*((?:[0-9a-fA-F]{2}(?:\s+|$))+)"
)
TIME_RE = re.compile(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?:\.\d+)?")
LOG_ID_RE = re.compile(r"^\[(\d+)\]")
ENDPOINT_RE = re.compile(r"(\d{1,3}(?:\.\d{1,3}){3}):(\d{1,5})")
REPORT_TIME_RE = re.compile(r"reportTime:(\d+)")


@dataclass(frozen=True)
class DigitPoint:
    index: int
    name: str
    ad: int
    point_type: int
    inverted: int
    unit: int


@dataclass
class Packet:
    line: int
    log_id: int
    log_time: str
    packet_epoch: int
    packet_time: str
    source_ip: str
    source_port: str
    report_time: int | None
    kind: str
    declared_count: int
    expected_bytes: int
    received_bytes: int
    complete: bool
    sequence: int | None
    available_payload_bytes: int
    available_records: int
    raw_hex: str
    payload: bytes
    source_format: str = "whole_pack_hex"
    count_source: str = "protocol"
    source_code: str = ""
    protocol_declared_count: int | None = None

    @property
    def packet_seconds_offset(self) -> float | None:
        if not self.log_time:
            return None
        logged = datetime.fromisoformat(self.log_time).replace(tzinfo=LOCAL_ZONE)
        return self.packet_epoch - logged.timestamp()


def load_digit(path: str | Path) -> list[DigitPoint]:
    raw = Path(path).read_bytes()
    # Existing CSM exports use GBK; GB18030 also covers GBK/GB2312.
    if raw.startswith((b"\xff\xfe", b"\xfe\xff")):
        text = raw.decode("utf-16")
    else:
        try:
            text = raw.decode("utf-8-sig")
        except UnicodeDecodeError:
            text = raw.decode("gb18030")
    points: list[DigitPoint] = []
    for line in text.splitlines():
        match = DIGIT_RE.match(line)
        if not match:
            continue
        index, name, ad, point_type, inverted, unit = match.groups()
        points.append(DigitPoint(
            int(index), name.strip(), int(ad), int(point_type),
            int(inverted), int(unit),
        ))
    if not points:
        raise ValueError("Digit INI 中没有解析到开关量点")
    by_ad: dict[int, DigitPoint] = {}
    duplicates: list[int] = []
    for point in points:
        if point.ad in by_ad:
            duplicates.append(point.ad)
        by_ad[point.ad] = point
    if duplicates:
        raise ValueError("Digit INI 的 AD 号重复: " + ",".join(map(str, duplicates[:20])))
    return points


def decode_packet(line: str, line_number: int) -> Packet:
    if is_record_log(line):
        record = decode_record_log(line)
        log_time = TIME_RE.search(line)
        log_id = LOG_ID_RE.match(line)
        payload = record["payload"]
        packet_time = datetime.fromtimestamp(record["epoch"], LOCAL_ZONE).strftime("%Y-%m-%d %H:%M:%S")
        return Packet(
            line=line_number, log_id=int(log_id.group(1)) if log_id else 0,
            log_time=log_time.group(0) if log_time else packet_time,
            packet_epoch=record["epoch"], packet_time=packet_time,
            source_ip="", source_port="", report_time=None,
            kind="full", declared_count=record["count"],
            expected_bytes=len(payload), received_bytes=len(payload),
            complete=True, sequence=None,
            available_payload_bytes=len(payload), available_records=0,
            raw_hex=payload.hex(" ").upper(), payload=payload,
            source_format="record", count_source="record_bytes",
            source_code=record["sourceCode"], protocol_declared_count=None,
        )
    hex_match = HEX_RE.search(line)
    if not hex_match:
        raise ValueError("未找到完整的十六进制报文")
    raw_hex = " ".join(hex_match.group(1).split()).upper()
    raw = bytes.fromhex(raw_hex)
    if len(raw) < 18 or raw[0] != 0x8F:
        raise ValueError("报文头错误或长度不足")
    if raw[7:10] != b"\x00\x00\xE0" or raw[10] != 0x17:
        raise ValueError("不是CL01 17H开关量报文")
    if raw[11] not in (0x80, 0x81):
        raise ValueError(f"不支持的数据子类型 {raw[11]:02X}H")
    kind = "full" if raw[11] == 0x80 else "change"
    declared_count = int.from_bytes(raw[12:14], "little")
    packet_epoch = int.from_bytes(raw[14:18], "little")
    expected_bytes = (
        18 + (declared_count + 7) // 8 + 5
        if kind == "full"
        else 18 + declared_count * 2 + 5
    )
    complete = len(raw) == expected_bytes and raw[-1] == 0xFF
    sequence = int.from_bytes(raw[-5:-1], "little") if complete else None
    payload_end = min(len(raw), 18 + expected_bytes - 23)
    payload = raw[18:payload_end]
    if kind == "full":
        available_payload_bytes = min(
            len(payload), (declared_count + 7) // 8
        )
        available_records = 0
    else:
        available_payload_bytes = min(len(payload), declared_count * 2)
        available_records = available_payload_bytes // 2

    log_time_match = TIME_RE.search(line)
    endpoint_match = ENDPOINT_RE.search(line)
    report_match = REPORT_TIME_RE.search(line)
    log_id_match = LOG_ID_RE.match(line)
    return Packet(
        line=line_number,
        log_id=int(log_id_match.group(1)) if log_id_match else 0,
        log_time=log_time_match.group(0) if log_time_match else "",
        packet_epoch=packet_epoch,
        packet_time=datetime.fromtimestamp(
            packet_epoch, LOCAL_ZONE
        ).strftime("%Y-%m-%d %H:%M:%S"),
        source_ip=endpoint_match.group(1) if endpoint_match else "",
        source_port=endpoint_match.group(2) if endpoint_match else "",
        report_time=int(report_match.group(1)) if report_match else None,
        kind=kind,
        declared_count=declared_count,
        expected_bytes=expected_bytes,
        received_bytes=len(raw),
        complete=complete,
        sequence=sequence,
        available_payload_bytes=available_payload_bytes,
        available_records=available_records,
        raw_hex=raw_hex,
        payload=payload,
        source_code=raw[4:7].decode("ascii"),
        protocol_declared_count=declared_count,
    )


def load_messages(log_path: str | Path, *, expected_source_code: str | None = None, source_format: str = "auto", allow_empty: bool = False) -> tuple[list[Packet], list[dict[str, Any]]]:
    if source_format not in ("auto", "whole_pack_hex", "record"):
        raise ValueError(f"不支持的原始信号来源: {source_format}")
    packets: list[Packet] = []
    invalid: list[dict[str, Any]] = []
    for line_number, line in enumerate(
        Path(log_path).read_text(encoding="utf-8-sig").splitlines(), 1
    ):
        is_record = is_record_log(line)
        if "whole_pack_hex:" not in line and not is_record:
            continue
        if source_format != "auto" and source_format != ("record" if is_record else "whole_pack_hex"):
            continue
        try:
            packet = decode_packet(line, line_number)
            if expected_source_code and packet.source_code != expected_source_code:
                raise ValueError(f"源站{packet.source_code}不符合配置{expected_source_code}")
            packets.append(packet)
        except (ValueError, IndexError) as error:
            invalid.append({
                "line": line_number,
                "category": "报文解析失败",
                "detail": str(error),
                "raw_line": line,
            })
    if source_format != "auto" and not packets and not allow_empty:
        raise ValueError(f"日志中未发现所选信号来源 {source_format} 的有效报文，请检查来源选择和日志内容")
    packets.sort(key=lambda packet: (packet.log_time or packet.packet_time, packet.line))
    return packets, invalid


def packet_full_bits(packet: Packet) -> Iterable[tuple[int, int]]:
    bit_count = min(
        packet.declared_count,
        packet.available_payload_bytes * 8,
    )
    for point in range(bit_count):
        yield point, (packet.payload[point // 8] >> (point % 8)) & 1


def packet_change_records(packet: Packet) -> Iterable[tuple[int, int, int]]:
    for index in range(packet.available_records):
        offset = index * 2
        word = int.from_bytes(packet.payload[offset:offset + 2], "little")
        yield index, word & 0x7FFF, (word >> 15) & 1


def build_result(
    points: list[DigitPoint], packets: list[Packet],
    invalid_messages: list[dict[str, Any]],
) -> dict[str, Any]:
    # Digit is a partial ordered definition. Packet bit positions map to entries
    # by file order; the AD field remains available as configuration metadata.
    point_by_position = {
        position: point for position, point in enumerate(points)
    }
    anomalies: list[dict[str, Any]] = []
    for item in invalid_messages:
        anomalies.append({
            "time": "", "severity": "error", "category": item["category"],
            "point": "", "device_name": "", "detail": item["detail"],
        })

    events: list[dict[str, Any]] = []
    latest_states: dict[int, dict[str, Any]] = {}
    change_total = 0
    mapped_events = 0
    unmapped_change_positions: set[int] = set()
    sequence_gaps: list[dict[str, Any]] = []
    previous_sequence: int | None = None
    previous_sequence_time = ""
    duplicate_packets = 0
    previous_identity = None

    for packet in packets:
        identity = (packet.source_format, packet.source_code, packet.packet_epoch, packet.log_time, packet.raw_hex) if packet.source_format == "record" else packet.raw_hex
        if identity == previous_identity:
            duplicate_packets += 1
        previous_identity = identity
        if not packet.complete:
            category = (
                "全量报文导出截断"
                if packet.kind == "full" else "变化报文导出截断"
            )
            anomalies.append({
                "time": packet.log_time,
                "severity": "warning",
                "category": category,
                "point": "",
                "device_name": "",
                "detail": (
                    f"声明{packet.declared_count}条，协议应{packet.expected_bytes}字节，"
                    f"搜索结果仅有{packet.received_bytes}字节；仅解析可读取部分"
                ),
            })

        if packet.kind == "full":
            latest_states.clear()
            for bit_position, raw_value in packet_full_bits(packet):
                mapped = point_by_position.get(bit_position)
                logical_value = raw_value ^ (mapped.inverted if mapped else 0)
                latest_states[bit_position] = {
                    "bit_position": bit_position,
                    "digit_index": mapped.index if mapped else "",
                    "digit_ad": mapped.ad if mapped else "",
                    "device_name": mapped.name if mapped else "",
                    "point_type": mapped.point_type if mapped else "",
                    "unit": mapped.unit if mapped else "",
                    "raw_value": raw_value,
                    "logical_value": logical_value,
                    "state": "合" if logical_value else "分",
                    "time": packet.log_time,
                    "source_kind": "full_partial" if not packet.complete else "full",
                    "line": packet.line,
                }
            # A full packet has its own integrity number, but export truncation
            # prevents reading it here. Any later change sequence therefore
            # cannot be compared with the last change before this full packet.
            previous_sequence = None
            previous_sequence_time = ""
            continue

        now_sequence = packet.sequence
        if now_sequence is not None:
            if previous_sequence is not None and now_sequence > previous_sequence + 1:
                gap = {
                    "from_sequence": previous_sequence,
                    "to_sequence": now_sequence,
                    "missing": now_sequence - previous_sequence - 1,
                    "from_time": previous_sequence_time,
                    "to_time": packet.log_time,
                }
                sequence_gaps.append(gap)
                anomalies.append({
                    "time": packet.log_time,
                    "severity": "warning",
                    "category": "完整性编号断档",
                    "point": "",
                    "device_name": "",
                    "detail": (
                        f"编号{previous_sequence}→{now_sequence}，"
                        f"相差{gap['missing']}个编号"
                    ),
                })
            previous_sequence = now_sequence
            previous_sequence_time = packet.log_time

        for record_index, bit_position, raw_value in packet_change_records(packet):
            change_total += 1
            mapped = point_by_position.get(bit_position)
            logical_value = raw_value ^ (mapped.inverted if mapped else 0)
            if mapped:
                mapped_events += 1
            else:
                unmapped_change_positions.add(bit_position)
            event = {
                "time": packet.log_time,
                "packet_time": packet.packet_time,
                "source_ip": packet.source_ip,
                "source_port": packet.source_port,
                "sequence": packet.sequence or "",
                "line": packet.line,
                "record_index": record_index,
                "bit_position": bit_position,
                "digit_index": mapped.index if mapped else "",
                "digit_ad": mapped.ad if mapped else "",
                "device_name": mapped.name if mapped else "",
                "point_type": mapped.point_type if mapped else "",
                "unit": mapped.unit if mapped else "",
                "inverted": mapped.inverted if mapped else "",
                "raw_value": raw_value,
                "logical_value": logical_value,
                "state": (
                    ("取反后" if mapped and mapped.inverted else "")
                    + ("合" if logical_value else "分")
                ),
            }
            events.append(event)
            latest_states[bit_position] = {
                key: event[key] for key in (
                    "bit_position", "digit_index", "digit_ad",
                    "device_name", "point_type", "unit",
                    "raw_value", "logical_value", "state",
                    "time",
                )
            } | {"source_kind": "change", "line": packet.line}

    if unmapped_change_positions:
        anomalies.append({
            "time": "",
            "severity": "warning",
            "category": "Digit配置未覆盖变化点",
            "point": ",".join(map(str, sorted(unmapped_change_positions))),
            "device_name": "",
            "detail": (
                f"{len(unmapped_change_positions)}个位序不在Digit文件前"
                f"{len(points)}位的映射范围内"
            ),
        })

    full_count = max(
        (packet.declared_count for packet in packets if packet.kind == "full"),
        default=0,
    )
    record_padding = (
        0 < full_count - len(points) < 8
        and all(packet.source_format == "record" for packet in packets)
        and all(((packet.payload[position // 8] >> (position % 8)) & 1) == 0
                for packet in packets for position in range(len(points), packet.declared_count))
    )
    if full_count > len(points) and not record_padding:
        anomalies.append({
            "time": "",
            "severity": "info",
            "category": "Digit为部分有序配置",
            "point": f"{len(points)}..{full_count - 1}",
            "device_name": "",
            "detail": (
                f"按顺序映射前{len(points)}位；其余"
                f"{full_count - len(points)}位没有Digit定义"
            ),
        })
    if not any(packet.kind == "full" and packet.complete for packet in packets):
        anomalies.append({
            "time": "",
            "severity": "error",
            "category": "缺少完整全量基线",
            "point": "",
            "device_name": "",
            "detail": (
                "搜索结果中的所有全量包均被截断；只能从可读取的低位码区"
                "和变化包恢复部分设备状态，不能确认全站初始状态"
            ),
        })

    message_rows = []
    for packet in packets:
        row = asdict(packet)
        row.pop("payload")
        row["packet_seconds_offset"] = (
            round(packet.packet_seconds_offset, 3)
            if packet.packet_seconds_offset is not None else ""
        )
        message_rows.append(row)

    kinds = Counter(packet.kind for packet in packets)
    complete_kinds = Counter(
        packet.kind for packet in packets if packet.complete
    )
    type_counts = Counter(str(point.point_type) for point in points)
    unit_counts = Counter(str(point.unit) for point in points)
    source_codes = {packet.source_code for packet in packets if packet.source_code}
    report = {
        "protocol": "CL01 17H/80H full, 17H/81H change, Record-only full bitmap; LSB-first bits",
        "station": {
            "letter_code": next(iter(source_codes)) if len(source_codes) == 1 else "",
            "name": "",
            "map_station_code": "",
        },
        "digit": {
            "points": len(points),
            "ad_min": min(point.ad for point in points),
            "ad_max": max(point.ad for point in points),
            "mapping_mode": "file_order_to_packet_bit_position",
            "record_zero_tail_bits": full_count - len(points) if record_padding else 0,
            "type_counts": dict(sorted(type_counts.items(), key=lambda x: int(x[0]))),
            "unit_counts": dict(sorted(unit_counts.items(), key=lambda x: int(x[0]))),
            "inverted_points": sum(point.inverted != 0 for point in points),
        },
        "messages": {
            "packets": len(packets),
            "full": kinds["full"],
            "change": kinds["change"],
            "complete_full": complete_kinds["full"],
            "complete_change": complete_kinds["change"],
            "truncated_full": kinds["full"] - complete_kinds["full"],
            "truncated_change": kinds["change"] - complete_kinds["change"],
            "invalid": len(invalid_messages),
            "duplicate_consecutive": duplicate_packets,
            "declared_full_points": max((packet.declared_count for packet in packets if packet.kind == "full" and packet.count_source == "protocol"), default=None),
            "available_full_points": full_count,
            "record_full": sum(packet.source_format == "record" for packet in packets),
            "record_count_note": "Record路数按字节容量计算，末字节可能包含填充位；原始声明路数与完整性编号未知",
            "first_log_time": packets[0].log_time if packets else "",
            "last_log_time": packets[-1].log_time if packets else "",
        },
        "decoding": {
            "change_records": change_total,
            "mapped_change_records": mapped_events,
            "unmapped_change_records": change_total - mapped_events,
            "latest_state_points": len(latest_states),
            "integrity_gap_events": len(sequence_gaps),
            "missing_integrity_numbers": sum(
                item["missing"] for item in sequence_gaps
            ),
        },
        "sequence_gaps": sequence_gaps,
        "anomalies": anomalies,
    }
    return {
        "report": report,
        "messages": message_rows,
        "events": events,
        "latest_states": sorted(
            latest_states.values(), key=lambda row: row["bit_position"]
        ),
    }


def write_csv(
    path: Path, rows: list[dict[str, Any]], fieldnames: list[str]
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8-sig", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(rows)


def parse_and_write(
    digit_path: str | Path, log_path: str | Path, output_dir: str | Path
) -> dict[str, Any]:
    points = load_digit(digit_path)
    packets, invalid = load_messages(log_path)
    result = build_result(points, packets, invalid)
    output = Path(output_dir)
    output.mkdir(parents=True, exist_ok=True)
    write_csv(
        output / "digit_points.csv",
        [asdict(point) for point in points],
        ["index", "name", "ad", "point_type", "inverted", "unit"],
    )
    write_full_signal_matrix(output / "full_signal_by_time.csv", points, packets)
    write_csv(
        output / "messages.csv",
        result["messages"],
        [
            "line", "log_id", "log_time", "packet_time", "packet_seconds_offset",
            "source_ip", "source_port", "report_time", "kind",
            "declared_count", "expected_bytes", "received_bytes", "complete",
            "sequence", "available_payload_bytes", "available_records", "raw_hex",
        ],
    )
    write_csv(
        output / "change_events.csv",
        result["events"],
        [
            "time", "packet_time", "source_ip", "source_port", "sequence",
            "line", "record_index", "bit_position", "digit_index", "digit_ad",
            "device_name", "point_type", "unit", "inverted", "raw_value",
            "logical_value", "state",
        ],
    )
    write_csv(
        output / "latest_states.csv",
        result["latest_states"],
        [
            "bit_position", "digit_index", "digit_ad", "device_name",
            "point_type", "unit", "raw_value", "logical_value", "state",
            "time", "source_kind", "line",
        ],
    )
    write_csv(
        output / "anomalies.csv",
        result["report"]["anomalies"],
        ["time", "severity", "category", "point", "device_name", "detail"],
    )
    (output / "summary.json").write_text(
        json.dumps(result["report"], ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    return result["report"]


def write_full_signal_matrix(
    path: Path, points: list[DigitPoint], packets: list[Packet]
) -> None:
    """Export Digit rows against full-packet log times, without replaying changes."""
    full_packets = sorted(
        (packet for packet in packets if packet.kind == "full"),
        key=lambda packet: (packet.log_time or packet.packet_time, packet.line),
    )
    times = [packet.log_time or packet.packet_time for packet in full_packets]
    counts = Counter(times)
    headers = [
        f"{time} [line={packet.line}]" if counts[time] > 1 else time
        for time, packet in zip(times, full_packets)
    ]
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8-sig", newline="") as handle:
        writer = csv.writer(handle)
        writer.writerow(["index", "name", "ad", "point_type", "inverted", "unit", *headers])
        for position, point in enumerate(points):
            values = [
                (packet.payload[position // 8] >> (position % 8)) & 1
                if position < min(packet.declared_count, packet.available_payload_bytes * 8)
                else ""
                for packet in full_packets
            ]
            writer.writerow([point.index, point.name, point.ad, point.point_type,
                             point.inverted, point.unit, *values])


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--digit", required=True, help="Digit INI 文件")
    parser.add_argument("--log", required=True, help="TYD 搜索结果或原始日志")
    parser.add_argument("--output-dir", required=True)
    args = parser.parse_args()
    report = parse_and_write(args.digit, args.log, args.output_dir)
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
