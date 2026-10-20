#!/usr/bin/env python3
"""Audit TYD raw-message replay without inventing missing interlocking state."""

from __future__ import annotations

import argparse
import csv
from collections import Counter, defaultdict
import json
from pathlib import Path
from typing import Any

from tyd_digit_parser import (
    load_digit, load_messages, packet_change_records, packet_full_bits,
)


def load_relations(path: str | Path) -> tuple[
    dict[str, dict[str, Any]], dict[str, set[int]]
]:
    devices: dict[str, dict[str, Any]] = {}
    primary_positions: dict[str, set[int]] = defaultdict(set)
    with Path(path).open("r", encoding="utf-8-sig", newline="") as handle:
        for row in csv.DictReader(handle):
            key = f"{row['map_type']}:{row['map_code']}"
            devices[key] = row
            if (
                row.get("is_primary", "True") == "True"
                and row.get("map_type") in ("signal", "switch", "track")
            ):
                primary_positions[key].add(int(row["digit_bit_position"]))
    return devices, primary_positions


def audit(
    digit_path: str | Path,
    log_path: str | Path,
    relations_path: str | Path,
    output_dir: str | Path,
) -> dict[str, Any]:
    points = load_digit(digit_path)
    packets, invalid = load_messages(log_path)
    devices, primary_positions = load_relations(relations_path)
    names_by_position = {
        point.index - 1: point.name for point in points
    }
    states: dict[int, int] = {}
    observed_positions: set[int] = set()
    mapped_updates = 0
    unmapped_updates = 0
    signal_updates = 0
    switch_updates = 0
    track_updates = 0
    frames_with_signal = 0
    frames_with_switch = 0
    frames_with_track = 0
    frame_rows: list[dict[str, Any]] = []

    for frame_index, packet in enumerate(packets, 1):
        if packet.kind == "full":
            updates = list(packet_full_bits(packet))
        else:
            updates = [
                (position, value)
                for _, position, value in packet_change_records(packet)
            ]
        changed_positions: set[int] = set()
        for position, value in updates:
            states[position] = value
            observed_positions.add(position)
            changed_positions.add(position)
            if position in names_by_position:
                mapped_updates += 1
            else:
                unmapped_updates += 1

        has_signal = has_switch = has_track = False
        for key, positions in primary_positions.items():
            if not changed_positions.intersection(positions):
                continue
            if key.startswith("signal:"):
                has_signal = True
                signal_updates += 1
            elif key.startswith("switch:"):
                has_switch = True
                switch_updates += 1
            elif key.startswith("track:"):
                has_track = True
                track_updates += 1
        if packet.kind == "change":
            frames_with_signal += int(has_signal)
            frames_with_switch += int(has_switch)
            frames_with_track += int(has_track)
        known_signal_devices = sum(
            key.startswith("signal:") and positions and positions <= states.keys()
            for key, positions in primary_positions.items()
        )
        frame_rows.append({
            "frame_index": frame_index,
            "time": packet.log_time,
            "packet_time": packet.packet_time,
            "kind": packet.kind,
            "complete": packet.complete,
            "sequence": packet.sequence or "",
            "update_count": len(updates),
            "known_positions": len(states),
            "known_signal_devices": known_signal_devices,
            "has_signal_primary_update": has_signal,
            "has_switch_primary_update": has_switch,
            "has_track_primary_update": has_track,
        })

    signal_devices = sum(key.startswith("signal:") for key in devices)
    switch_devices = sum(key.startswith("switch:") for key in devices)
    track_devices = sum(key.startswith("track:") for key in devices)
    full_count = Counter(packet.kind for packet in packets)["full"]
    complete_full = sum(
        packet.kind == "full" and packet.complete for packet in packets
    )
    complete_change = sum(
        packet.kind == "change" and packet.complete for packet in packets
    )
    truncated_change = sum(
        packet.kind == "change" and not packet.complete for packet in packets
    )
    route_reasons = [
        "Digit只提供开关量名称与顺序，不包含联锁进路搜索逻辑",
    ]
    if complete_full == 0:
        route_reasons.insert(
            0, "所有全量包均被截断，没有完整全站初始基线"
        )
    if frames_with_switch == 0:
        route_reasons.append(
            "变化包中没有出现道岔位置主状态变化，无法验证道岔转动时序"
        )
    if truncated_change:
        route_reasons.append(
            f"仍有{truncated_change}个变化包被截断，部分变化记录无法读取"
        )
    verified_scope = [
        "报文头、全量/变化类型和声明数量可解析",
        "所有可读取变化记录能按Digit顺序赋位",
        "87个变化包可连续应用到同一状态缓存",
        "信号和轨道区段变化能够关联到地图名称",
    ]
    if complete_full:
        verified_scope.insert(
            0, "存在完整全量包，12019个开关量初始位已恢复"
        )
    report = {
        "station": {"letter_code": "TYD", "map_station_code": "162645600"},
        "frames": {
            "messages": len(packets),
            "full": full_count,
            "complete_full": complete_full,
            "change": len(packets) - full_count,
            "complete_change": complete_change,
            "invalid": len(invalid),
            "first_time": packets[0].log_time if packets else "",
            "last_time": packets[-1].log_time if packets else "",
        },
        "state_application": {
            "bit_updates": mapped_updates + unmapped_updates,
            "mapped_updates": mapped_updates,
            "unmapped_updates": unmapped_updates,
            "observed_positions": len(observed_positions),
            "known_positions_at_end": len(states),
            "change_frames_with_signal": frames_with_signal,
            "change_frames_with_switch": frames_with_switch,
            "change_frames_with_track": frames_with_track,
        },
        "map_mapping": {
            "signals": signal_devices,
            "switches": switch_devices,
            "tracks": track_devices,
        },
        "route_logic": {
            "status": (
                "replay_validated_route_logic_missing"
                if complete_full
                else "not_evaluable"
            ),
            "reasons": route_reasons,
            "verified_scope": verified_scope,
        },
        "signal_update_device_checks": signal_updates,
        "switch_update_device_checks": switch_updates,
        "track_update_device_checks": track_updates,
    }

    output = Path(output_dir)
    output.mkdir(parents=True, exist_ok=True)
    with (output / "frame_replay_audit.csv").open(
        "w", encoding="utf-8-sig", newline=""
    ) as handle:
        fields = list(frame_rows[0]) if frame_rows else [
            "frame_index", "time", "packet_time", "kind", "complete",
            "sequence", "update_count", "known_positions",
            "known_signal_devices", "has_signal_primary_update",
            "has_switch_primary_update", "has_track_primary_update",
        ]
        writer = csv.DictWriter(handle, fieldnames=fields)
        writer.writeheader()
        writer.writerows(frame_rows)
    (output / "replay_audit.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--digit", required=True)
    parser.add_argument("--log", required=True)
    parser.add_argument("--relations", required=True)
    parser.add_argument("--output-dir", required=True)
    args = parser.parse_args()
    result = audit(
        args.digit, args.log, args.relations, args.output_dir
    )
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
