#!/usr/bin/env python3
"""Build map-device to ordered Digit-bit relations by exact name boundaries."""

from __future__ import annotations

import argparse
import csv
import json
from dataclasses import asdict
from pathlib import Path
import re
import sqlite3
import unicodedata
from typing import Any

from tyd_digit_parser import DigitPoint, load_digit


ROMAN_COMPAT = {
    "Ⅰ": "I", "Ⅱ": "II", "Ⅲ": "III", "Ⅳ": "IV",
    "Ⅴ": "V", "Ⅵ": "VI", "Ⅶ": "VII", "Ⅷ": "VIII",
}
SIGNAL_STATE_SUFFIXES = {
    "H", "U", "L", "LL", "LU", "UU", "USU", "A", "B", "HB", "HS", "DS", "BR", "BS", "LS", "US",
}
SWITCH_STATE_SUFFIXES = {"L", "U", "DS", "DF", "QH", "QB"}


def canonical_name(value: str) -> str:
    text = unicodedata.normalize("NFKC", str(value or "").strip())
    for source, target in ROMAN_COMPAT.items():
        text = text.replace(source, target)
    return text.upper()


def name_base(value: str) -> str:
    """Return the device base before an aspect/position suffix."""
    text = canonical_name(value)
    cut = len(text)
    for marker in ("-", "("):
        index = text.find(marker)
        if index >= 0:
            cut = min(cut, index)
    return text[:cut].strip()


def suffix(value: str, base: str) -> str:
    text = canonical_name(value)
    if not text.startswith(base):
        return ""
    remainder = text[len(base):]
    if remainder.startswith("("):
        close = remainder.find(")")
        if close >= 0:
            remainder = remainder[close + 1:]
    return remainder.removeprefix("-")


def switch_numbers(value: str) -> set[str]:
    """Extract numeric switch identities from grouped names such as 19<21>/25<23>-L."""
    normalized = canonical_name(value)
    text = normalized.rsplit("-", 1)[0] if normalized.endswith(("-QH", "-QB")) else normalized.split("-", 1)[0]
    if normalized.endswith(("-QH", "-QB")):
        text = text.removesuffix("DG")
    text = text.replace("-", "/")
    text = re.sub(r"\([^)]*\)", "", text)
    if not (
        re.fullmatch(r"\d+(?:[</>]+\d+)*[</>]*", text)
        or re.fullmatch(r"\d+[尖心]", text)
    ):
        return set()
    return set(re.findall(r"\d+", text))


def load_map_devices(
    map_path: str | Path, station_prefix: str
) -> list[dict[str, str]]:
    conn = sqlite3.connect(
        f"{Path(map_path).resolve().as_uri()}?mode=ro", uri=True
    )
    devices: list[dict[str, str]] = []
    try:
        for map_type, table in (
            ("signal", "signal"),
            ("switch", "switch"),
            ("track", "track_circuit"),
        ):
            rows = conn.execute(
                f"SELECT code,COALESCE(name,'') FROM t_{table}_comm "
                "WHERE stcode LIKE ? ORDER BY name,code",
                (str(station_prefix)[:7] + "%",),
            )
            devices.extend({
                "map_type": map_type,
                "map_code": str(code),
                "map_name": str(name),
                "map_norm": canonical_name(name),
            } for code, name in rows if str(name).strip())
    finally:
        conn.close()
    return devices


def load_switch_aliases(digit_path: str | Path) -> dict[str, str]:
    """Read the configured physical halves of double-slip turnouts."""
    path = next((p for p in Path(digit_path).parent.iterdir()
                 if p.name.lower() == "teee.ini"), None)
    if path is None:
        return {}
    raw = path.read_bytes()
    try:
        text = raw.decode("utf-8-sig")
    except UnicodeDecodeError:
        text = raw.decode("gb18030")
    aliases: dict[str, str] = {}
    active = False
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("["):
            active = line == "[交分道岔列表]"
        elif active and "=" in line:
            pair = line.split("=", 1)[1].split(";", 1)[0].split(",")
            if len(pair) == 2 and all(value.strip().isdigit() for value in pair):
                source, target = (value.strip() for value in pair)
                aliases[target] = source
    return aliases


def build_relations(
    devices: list[dict[str, str]], points: list[DigitPoint],
    switch_aliases: dict[str, str] | None = None,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    relations: list[dict[str, Any]] = []
    for device in devices:
        map_type = device["map_type"]
        map_name = device["map_name"]
        normalized = device["map_norm"]
        base = name_base(map_name)
        for point in points:
            digit_norm = canonical_name(point.name)
            matched = False
            relation_family = ""
            relation_suffix = ""
            match_rule = ""
            primary = False

            if map_type == "signal":
                if name_base(point.name) == base:
                    matched = True
                    relation_family = "signal"
                    relation_suffix = suffix(point.name, base)
                    match_rule = "signal_base_exact"
                    primary = relation_suffix in SIGNAL_STATE_SUFFIXES
            elif map_type == "switch" and normalized.isdigit():
                position_source = (switch_aliases or {}).get(normalized, normalized)
                position_point = re.sub(r"<[^>]*>", "", point.name) if switch_aliases else point.name
                is_occupancy = digit_norm.endswith(("-QH", "-QB"))
                match_name = normalized if is_occupancy else position_source
                match_point = point.name if is_occupancy else position_point
                if match_name in switch_numbers(match_point):
                    matched = True
                    relation_family = "switch"
                    relation_suffix = (digit_norm.rsplit("-", 1)[-1] if digit_norm.endswith(("-QH", "-QB"))
                                       else suffix(point.name, name_base(point.name)))
                    match_rule = ("switch_configured_alias" if not is_occupancy and position_source != normalized
                                  else "switch_number_exact")
                    primary = relation_suffix in SWITCH_STATE_SUFFIXES
            elif map_type == "track":
                # Hyphens inside a section name (51-57DG) are part of its
                # identity; only strip the suffix after the complete name.
                if digit_norm == normalized or digit_norm.startswith(normalized + "-") or digit_norm.startswith(normalized + "("):
                    matched = True
                    relation_family = "track"
                    relation_suffix = suffix(point.name, normalized)
                    match_rule = "track_base_exact"
                    primary = relation_suffix in {"H", "B", "QH", "QB"}

            if not matched:
                continue
            qualifier = ""
            if "(列控系统)" in digit_norm:
                qualifier = "列控系统副本"
            elif "(SC)" in digit_norm:
                qualifier = "SC副本"
            relations.append({
                **device,
                "relation_family": relation_family,
                "relation_suffix": relation_suffix,
                "qualifier": qualifier,
                "is_primary": primary,
                "digit_index": point.index,
                "digit_bit_position": point.index - 1,
                "digit_ad": point.ad,
                "digit_name": point.name,
                "digit_norm": digit_norm,
                "digit_type": point.point_type,
                "digit_unit": point.unit,
                "match_rule": match_rule,
            })

    grouped: dict[tuple[str, str, str], list[dict[str, Any]]] = {}
    for relation in relations:
        grouped.setdefault((
            relation["map_type"], relation["map_code"], relation["map_name"]
        ), []).append(relation)
    summaries: list[dict[str, Any]] = []
    for device in devices:
        key = device["map_type"], device["map_code"], device["map_name"]
        related = grouped.get(key, [])
        primary = [row for row in related if row["is_primary"]]
        all_bits = ",".join(str(row["digit_bit_position"]) for row in related)
        primary_bits = ",".join(str(row["digit_bit_position"]) for row in primary)
        primary_names = ",".join(row["digit_name"] for row in primary)
        summaries.append({
            **device,
            "relation_count": len(related),
            "primary_count": len(primary),
            "all_bit_positions": all_bits,
            "primary_bit_positions": primary_bits,
            "primary_digit_names": primary_names,
            "status": (
                "matched_primary" if primary
                else "matched_aux_only" if related
                else "unmatched"
            ),
        })
    return relations, summaries


def write_csv(
    path: Path, rows: list[dict[str, Any]], fields: list[str]
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8-sig", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fields, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(rows)


def compact_mapping_rows(
    summaries: list[dict[str, Any]], map_type: str
) -> list[dict[str, Any]]:
    """Merge duplicate map geometries sharing one station-device name."""
    grouped: dict[str, list[dict[str, Any]]] = {}
    for row in summaries:
        if row["map_type"] == map_type:
            grouped.setdefault(row["map_name"], []).append(row)
    result: list[dict[str, Any]] = []
    for name, rows in sorted(grouped.items()):
        positions = sorted({
            int(value)
            for row in rows
            for value in row["primary_bit_positions"].split(",")
            if value
        })
        digit_names = sorted({
            value
            for row in rows
            for value in row["primary_digit_names"].split(",")
            if value
        })
        result.append({
            "map_type": map_type,
            "map_name": name,
            "map_codes": ",".join(sorted({row["map_code"] for row in rows})),
            "primary_bit_positions": ",".join(map(str, positions)),
            "primary_digit_names": ",".join(digit_names),
            "status": (
                "matched_primary"
                if positions else rows[0]["status"]
            ),
        })
    return result


def generate(
    map_path: str | Path,
    digit_path: str | Path,
    station_prefix: str,
    output_dir: str | Path,
) -> dict[str, Any]:
    devices = load_map_devices(map_path, station_prefix)
    points = load_digit(digit_path)
    relations, summaries = build_relations(devices, points, load_switch_aliases(digit_path))
    output = Path(output_dir)
    write_csv(
        output / "map_digit_relations.csv",
        relations,
        [
            "map_type", "map_code", "map_name", "map_norm", "relation_family",
            "relation_suffix", "qualifier", "is_primary", "digit_index",
            "digit_bit_position", "digit_ad", "digit_name", "digit_norm",
            "digit_type", "digit_unit", "match_rule",
        ],
    )
    write_csv(
        output / "map_primary_relations.csv",
        [row for row in relations if row["is_primary"]],
        [
            "map_type", "map_code", "map_name", "relation_family",
            "relation_suffix", "qualifier", "digit_index",
            "digit_bit_position", "digit_ad", "digit_name", "digit_type",
            "digit_unit", "match_rule",
        ],
    )
    write_csv(
        output / "map_device_summary.csv",
        summaries,
        [
            "map_type", "map_code", "map_name", "map_norm", "relation_count",
            "primary_count", "all_bit_positions", "primary_bit_positions",
            "primary_digit_names", "status",
        ],
    )
    compact_fields = [
        "map_type", "map_name", "map_codes", "primary_bit_positions",
        "primary_digit_names", "status",
    ]
    for map_type in ("signal", "switch", "track"):
        write_csv(
            output / f"{map_type}_bit_mapping.csv",
            compact_mapping_rows(summaries, map_type),
            compact_fields,
        )
    write_csv(
        output / "map_unmatched.csv",
        [row for row in summaries if row["status"] == "unmatched"],
        [
            "map_type", "map_code", "map_name", "map_norm", "relation_count",
            "primary_count", "status",
        ],
    )
    reports = {}
    for map_type in ("signal", "switch", "track"):
        subset = [row for row in summaries if row["map_type"] == map_type]
        reports[map_type] = {
            "devices": len(subset),
            "matched_primary": sum(row["status"] == "matched_primary" for row in subset),
            "matched_aux_only": sum(row["status"] == "matched_aux_only" for row in subset),
            "unmatched": sum(row["status"] == "unmatched" for row in subset),
            "relations": sum(row["relation_count"] for row in subset),
        }
    report = {
        "station_prefix": str(station_prefix)[:7],
        "digit_points": len(points),
        "map_devices": len(devices),
        "relations": len(relations),
        "by_type": reports,
    }
    (output / "summary.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--map", required=True)
    parser.add_argument("--digit", required=True)
    parser.add_argument("--station-prefix", default="1626456")
    parser.add_argument("--output-dir", required=True)
    args = parser.parse_args()
    report = generate(
        args.map, args.digit, args.station_prefix, args.output_dir
    )
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
