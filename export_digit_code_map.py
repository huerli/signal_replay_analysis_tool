#!/usr/bin/env python3
"""Export map/Digit relations in a codeMapData-like JSON envelope."""

from __future__ import annotations

from raw_signal_decode import digit_signal_aspect_code

import argparse
import csv
from collections import defaultdict
import json
from pathlib import Path
from typing import Any


def load_primary_relations(
    path: str | Path,
) -> dict[tuple[str, str], list[dict[str, str]]]:
    grouped: dict[tuple[str, str], list[dict[str, str]]] = defaultdict(list)
    with Path(path).open("r", encoding="utf-8-sig", newline="") as handle:
        for row in csv.DictReader(handle):
            if row.get("qualifier"):
                continue
            grouped[(row["map_type"], row["map_name"])].append(row)
    for rows in grouped.values():
        rows.sort(key=lambda row: int(row["digit_bit_position"]))
    return grouped


def build_code_map(
    grouped: dict[tuple[str, str], list[dict[str, str]]]
) -> dict[str, Any]:
    light_list: list[str] = []
    switch_list: list[str] = []
    railway_list: list[str] = []
    signal_metadata: dict[str, dict[str, int]] = {}

    for (map_type, name), rows in sorted(grouped.items()):
        if map_type == "signal":
            refs = []
            seen = set()
            if rows and any("map_function_type" in row or "map_attach" in row for row in rows):
                signal_metadata[name] = {
                    "functionType": int(rows[0].get("map_function_type") or 0),
                    "attach": int(rows[0].get("map_attach") or 0),
                }
            for row in rows:
                point_type = digit_signal_aspect_code(
                    row.get("relation_suffix", ""),
                    int(row.get("map_function_type") or 0),
                    int(row.get("map_attach") or 0),
                )
                if point_type is None:
                    continue
                identity = (row["digit_name"], row["digit_bit_position"])
                if identity in seen:
                    continue
                seen.add(identity)
                refs.append(
                    f"{row['digit_name']};{point_type};0;{row['digit_bit_position']}"
                )
            if refs:
                light_list.append(",".join([name, "4", *refs]))
        elif map_type == "switch":
            refs = []
            seen = set()
            for row in rows:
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
            red = [row for row in rows if row.get("relation_suffix") in {"H", "QH"}]
            white = [row for row in rows if row.get("relation_suffix") in {"B", "QB"}]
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
    return {
        "lightList": light_list,
        "signalMetadata": signal_metadata,
        "switchList": switch_list,
        "addSwitch": [],
        "railwayList": railway_list,
        "logicList": [],
        "srcSpecialDict": {},
    }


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
        "codeMapData": json.dumps(code_map, ensure_ascii=False, separators=(",", ":")),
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
