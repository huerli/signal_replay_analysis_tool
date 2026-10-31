#!/usr/bin/env python3
"""Export map/Digit relations in a codeMapData-like JSON envelope."""

from __future__ import annotations

from raw_signal_decode import digit_signal_aspect_code

import argparse
import csv
from collections import defaultdict
import json
from pathlib import Path
import re
from typing import Any


def group_relations(
    rows: list[dict[str, str]] | tuple[dict[str, str], ...],
) -> dict[tuple[str, str], list[dict[str, str]]]:
    """Group replay relations by map element, preserving Digit bit order."""
    grouped: dict[tuple[str, str], list[dict[str, str]]] = defaultdict(list)
    for row in rows:
        if row.get("qualifier"):
            continue
        grouped[(row["map_type"], row["map_name"])].append(row)
    for grouped_rows in grouped.values():
        grouped_rows.sort(key=lambda row: int(row["digit_bit_position"]))
    return grouped


def load_primary_relations(
    path: str | Path,
) -> dict[tuple[str, str], list[dict[str, str]]]:
    with Path(path).open("r", encoding="utf-8-sig", newline="") as handle:
        return group_relations(list(csv.DictReader(handle)))


def build_code_map(
    grouped: dict[tuple[str, str], list[dict[str, str]]],
    *,
    include_signal_metadata: bool = True,
) -> dict[str, Any]:
    light_list: list[str] = []
    switch_list: list[str] = []
    railway_list: list[str] = []
    signal_metadata: dict[str, dict[str, int]] = {}

    # The protocol binds controls in station-configuration order. Preserve
    # the order established by CONDLL/teee instead of sorting by display name.
    for (map_type, name), rows in grouped.items():
        if map_type == "signal":
            refs = []
            seen = set()
            if rows and any("map_function_type" in row or "map_attach" in row for row in rows):
                signal_metadata[name] = {
                    "functionType": int(rows[0].get("map_function_type") or 0),
                    "attach": int(rows[0].get("map_attach") or 0),
                }
            # Reference order follows the signal lamp fields, not bit addresses.
            lamp_order = {suffix: index for index, suffix in enumerate((
                "H", "L", "U", "B", "A", "LL", "UU", "USU",
                "HS", "BR", "BS", "LS", "US", "LU", "HB",
            ))}
            for row in sorted(rows, key=lambda row: (
                lamp_order.get(row.get("relation_suffix", ""), len(lamp_order)),
                int(row["digit_bit_position"]),
            )):
                point_type = digit_signal_aspect_code(
                    row.get("relation_suffix", ""),
                    int(row.get("map_function_type") or 0),
                    int(row.get("map_attach") or 0),
                )
                if point_type is None:
                    continue
                # Platform state values are not lamp slot/aspect numbers.
                point_type = {5: 2, 6: 2, 7: 2, 8: 5, 9: 3,
                              10: 2, 11: 2, 12: 2, 13: 2}.get(point_type, point_type)
                identity = (row["digit_name"], row["digit_bit_position"])
                if identity in seen:
                    continue
                seen.add(identity)
                refs.append(
                    f"{row['digit_name']};{point_type};0;{row['digit_bit_position']}"
                )
            if refs:
                function_type = int(rows[0].get("map_function_type") or 0)
                attach = int(rows[0].get("map_attach") or 0)
                default_code = 4 if function_type == 5 and attach != 1 else 1
                light_list.append(",".join([name, str(default_code), *reversed(refs)]))
        elif map_type == "switch":
            refs = []
            seen = set()
            # Prefer a single turnout indication over a linked indication,
            # independently for each state; retain linked states as fallback.
            from map_digit_relation import canonical_name
            exact_suffixes = {
                row.get("relation_suffix", "") for row in rows
                if canonical_name(row["digit_name"]) == canonical_name(
                    name + "-" + row.get("relation_suffix", ""))
            }
            rows = [row for row in rows if
                    row.get("relation_suffix", "") not in exact_suffixes or
                    canonical_name(row["digit_name"]) == canonical_name(
                        name + "-" + row.get("relation_suffix", ""))]
            # Follow CONDLL reference order, independently of Digit bit addresses.
            for row in sorted(rows, key=lambda row: (
                {"L": 0, "U": 1, "QH": 2, "QB": 3, "DS": 4, "DF": 5}.get(
                    row.get("relation_suffix", ""), 6),
                int(row["digit_bit_position"]),
            )):
                # Model-specific indications are not whole-turnout controls.
                if re.search(r"[（(][^）)]*[）)]", row["digit_name"]):
                    continue
                state_code = {"L": 2, "U": 3, "DS": 4, "DF": 4}.get(
                    row.get("relation_suffix", "")
                )
                if state_code is None:
                    continue
                identity = (row["digit_name"], row["digit_bit_position"])
                if identity in seen:
                    continue
                seen.add(identity)
                refs.append(
                    f"{row['digit_name']};{state_code};0;{row['digit_bit_position']}"
                )
            if refs:
                switch_list.append(",".join([name, "4", *refs]))
        elif map_type == "track":
            from map_digit_relation import canonical_name

            def occupancy_rows(suffixes):
                candidates = [row for row in rows if row.get("relation_suffix") in suffixes]
                exact = [row for row in candidates if canonical_name(row["digit_name"]) ==
                         canonical_name(name + "-" + row["relation_suffix"])]
                return exact or candidates

            red = occupancy_rows({"H", "QH"})
            white = occupancy_rows({"B", "QB"})
            unique_red = list({
                (row["digit_name"], row["digit_bit_position"]): row for row in red
            }.values())
            unique_white = list({
                (row["digit_name"], row["digit_bit_position"]): row for row in white
            }.values())
            refs = [
                f"{row['digit_name']};0;0;{row['digit_bit_position']}"
                for row in [*unique_red, *unique_white]
            ]
            if refs:
                railway_list.append(",".join([
                    name, "0", "0", str(len(unique_red)), "1",
                    "0", str(len(unique_white)), "2", *refs,
                ]))
    code_map = {
        "lightList": light_list,
        "switchList": switch_list,
        "addSwitch": [],
        "railwayList": railway_list,
        "logicList": [],
        "srcSpecialDict": {
            "fjSwitchNameList": [],
            "bsSignalList": [],
            "telStaCode": "",
            "enableDcDs": 0,
        },
    }
    if include_signal_metadata:
        code_map["signalMetadata"] = signal_metadata
    return code_map


def write_code_map(
    grouped: dict[tuple[str, str], list[dict[str, str]]],
    station_code: str,
    mapcode_dir: str | Path = "mapcode",
    *,
    station_name: str | None = None,
    full_station_code: str | None = None,
    source_station_code: str = "",
) -> Path:
    """Write a platform-format code map as ``mapcode/code<7 digits>.json``."""
    station_code = str(station_code).strip()
    if not re.fullmatch(r"\d{7}", station_code):
        raise ValueError("站码必须是7位数字")
    output = Path(mapcode_dir) / f"code{station_code}.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    code_map = build_code_map(grouped, include_signal_metadata=False)
    payload = code_map
    if station_name is not None:
        from datetime import datetime
        from zoneinfo import ZoneInfo
        full_code = full_station_code or station_code + "00"
        timestamp = datetime.now(ZoneInfo("Asia/Shanghai")).isoformat(timespec="milliseconds")
        payload = {
            "stationName": station_name,
            "stationCode": full_code,
            "needMerge": 0,
            "mergeStaCode": full_code,
            "topStaCode": full_code,
            "sourceCompanyCode": "CL01",
            "sourceStaCode": source_station_code,
            "inputType": 3,
            "codeMapData": json.dumps(code_map, ensure_ascii=True, separators=(",", ":")),
            "updateTsSys": timestamp,
            "createTsSys": timestamp,
        }
    output.write_text(
        json.dumps(payload, ensure_ascii=False, separators=(",", ":")),
        encoding="utf-8",
    )
    return output


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--relations", required=True)
    parser.add_argument("--output", required=True)
    parser.add_argument("--digit-points", help="完整 digit_points.csv，嵌入 JSON 供逐位搜索使用")
    args = parser.parse_args()
    grouped = load_primary_relations(args.relations)
    code_map = build_code_map(grouped)
    envelope = {
        "stationName": "太原东",
        "stationCode": "162645600",
        "needMerge": 0,
        "mergeStaCode": "162645600",
        "topStaCode": "162645600",
        "sourceCompanyCode": "CL01",
        "sourceStaCode": "TYD",
        "inputType": 3,
        "mappingOnly": True,
        "mappingNote": (
            "按Digit文件顺序映射；信号H按signalMetadata区分列车红灯/独立调车蓝灯，L/LL=绿、B=白、A=蓝；ref格式为名称;状态值;是否逻辑;位号；"
            "logicList为空，不代表完整联锁配置"
        ),
        "codeMapData": json.dumps(code_map, ensure_ascii=True, separators=(",", ":")),
    }
    output = Path(args.output)
    candidates = ([Path(args.digit_points)] if args.digit_points else
                  [Path(args.relations).parent / "digit_points.csv",
                   Path(args.relations).parent.parent / "digit_points.csv"])
    for candidate in candidates:
        if candidate.is_file():
            with candidate.open(encoding="utf-8-sig", newline="") as handle:
                envelope["digitPoints"] = list(csv.DictReader(handle))
            break
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(
        json.dumps(envelope, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    expanded = output.with_suffix(".expanded.json")
    expanded.write_text(
        json.dumps({**envelope, "codeMapData": code_map}, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    print(json.dumps({
        "output": str(output),
        "expanded": str(expanded),
        "lightList": len(code_map["lightList"]),
        "switchList": len(code_map["switchList"]),
        "railwayList": len(code_map["railwayList"]),
        "logicList": 0,
    }, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
