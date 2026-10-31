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
ELEMENT_MAPPING_FIELDS = [
    "element_type", "element_code", "element_name", "mapping_status", "mapping_note",
    "primary_count", "primary_digit_names", "primary_bit_positions", "primary_digit_addresses",
    "condll_names", "condll_logic_names", "condll_references", "condll_ref_count",
    "condll_source_line", "relation_count", "map_function_type", "map_attach",
]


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
    """Extract complete switch identities, including W1 and grouped W2-W3."""
    normalized = canonical_name(value)
    text = normalized.rsplit("-", 1)[0] if normalized.endswith(("-QH", "-QB")) else normalized.split("-", 1)[0]
    if normalized.endswith(("-QH", "-QB")):
        text = text.removesuffix("DG")
    text = text.replace("-", "/")
    text = re.sub(r"\([^)]*\)", "", text)
    if not (
        re.fullmatch(r"[A-Z]*\d+(?:[</>]+[A-Z]*\d+)*[</>]*", text)
        or re.fullmatch(r"[A-Z]*\d+[尖心]", text)
    ):
        return set()
    return set(re.findall(r"[A-Z]*\d+", text))


def find_digit_stations(digit_path: str | Path, map_location: str | Path) -> list[dict[str, str]]:
    """Resolve a named Digit export against local map station names only."""
    digit = Path(digit_path)
    prefix = re.sub(r"digit$", "", digit.stem, flags=re.IGNORECASE)
    hints = {canonical_name(value) for value in (prefix, digit.parent.name, digit.parent.parent.name)
             if value and value.casefold() != "digit"}
    location = Path(map_location)
    paths = [location] if location.is_file() else sorted(location.glob("*.map")) if location.is_dir() else []
    stations: dict[str, dict[str, str]] = {}
    for path in paths:
        try:
            with sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True) as conn:
                for code, name in conn.execute("SELECT code,name FROM t_station"):
                    if canonical_name(name) in hints:
                        stations[str(code)] = dict(code=str(code), name=str(name),
                                                   station_code=str(code)[:7], map=str(path.resolve()))
        except sqlite3.Error:
            continue
    return list(stations.values())


def load_map_devices(
    map_path: str | Path, station_prefix: str
) -> list[dict[str, Any]]:
    conn = sqlite3.connect(
        f"{Path(map_path).resolve().as_uri()}?mode=ro", uri=True
    )
    devices: list[dict[str, Any]] = []
    try:
        for map_type, table in (
            ("signal", "signal"),
            ("switch", "switch"),
            ("track", "track_circuit"),
        ):
            columns = {row[1] for row in conn.execute(f"PRAGMA table_info(t_{table}_comm)")}
            function_type_expr = (
                "COALESCE(function_type,0)"
                if map_type == "signal" and "function_type" in columns else "0"
            )
            attach_expr = (
                "COALESCE(attach,0)"
                if map_type == "signal" and "attach" in columns else "0"
            )
            rows = conn.execute(
                f"SELECT code,COALESCE(name,''),{function_type_expr},{attach_expr} FROM t_{table}_comm "
                "WHERE stcode LIKE ? ORDER BY name,code",
                (str(station_prefix)[:7] + "%",),
            )
            devices.extend({
                "map_type": map_type,
                "map_code": str(code),
                "map_name": str(name),
                "map_norm": canonical_name(name),
                "map_function_type": int(function_type),
                "map_attach": int(attach),
            } for code, name, function_type, attach in rows if str(name).strip())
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


def _find_condll_path(digit_path: str | Path) -> Path | None:
    digit_file = Path(digit_path)
    digit_prefix = (
        digit_file.stem[:-5]
        if digit_file.stem.casefold().endswith("digit")
        else digit_file.stem
    )
    exact = next(
        (candidate for candidate in digit_file.parent.iterdir()
         if candidate.is_file()
         and candidate.stem.casefold() == (digit_prefix + "condll").casefold()
         and candidate.name.casefold().endswith("condll.ini")),
        None,
    )
    if exact is not None:
        return exact
    return next(
        (candidate for candidate in digit_file.parent.iterdir()
         if candidate.is_file() and candidate.name.casefold() == "condll.ini"),
        None,
    )


def _read_ordered_names(path: Path, section_name: str) -> list[str]:
    raw = path.read_bytes()
    try:
        text = raw.decode("utf-8-sig")
    except UnicodeDecodeError:
        text = raw.decode("gb18030")
    names: list[str] = []
    active = False
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if line.startswith("[") and line.endswith("]"):
            active = line == section_name
            continue
        if not active or "=" not in line:
            continue
        value = line.split("=", 1)[1].split(",", 1)[0].strip()
        if value and canonical_name(value) not in {canonical_name(name) for name in names}:
            names.append(value)
    return names


def load_map_element_order(digit_path: str | Path) -> dict[str, list[str]]:
    """Return the station display order used by the reference code-map format."""
    digit_file = Path(digit_path)
    order = {"signal": [], "switch": [], "track": []}
    condll_path = _find_condll_path(digit_file)
    if condll_path is not None:
        _, condll_rows = _read_condll(condll_path)
        order["signal"] = [
            row["name"] for row in condll_rows.get("[信号机]", [])
            if row["name"]
        ]
        order["switch"] = [
            row["name"] for row in condll_rows.get("[道岔]", [])
            if row["name"]
        ]
    teee_path = next(
        (candidate for candidate in digit_file.parent.iterdir()
         if candidate.is_file() and candidate.name.casefold() == "teee.ini"),
        None,
    )
    if teee_path is not None:
        if not order["signal"]:
            order["signal"] = _read_ordered_names(teee_path, "[信号机列表]")
        if not order["switch"]:
            order["switch"] = _read_ordered_names(teee_path, "[道岔列表]")
        order["track"] = _read_ordered_names(teee_path, "[区段列表]")
    return order


def order_map_devices(
    devices: list[dict[str, Any]], digit_path: str | Path
) -> list[dict[str, Any]]:
    """Reorder map controls by CONDLL drawing order and teee track order."""
    order = load_map_element_order(digit_path)
    result: list[dict[str, Any]] = []
    for map_type in ("signal", "switch", "track"):
        subset = [device for device in devices if device["map_type"] == map_type]
        positions: dict[str, int] = {}
        for index, name in enumerate(order[map_type]):
            positions.setdefault(canonical_name(name), index)
        fallback_start = len(positions)
        result.extend(
            device for _, device in sorted(
                enumerate(subset),
                key=lambda item: (
                    positions.get(
                        item[1].get("map_norm") or canonical_name(item[1]["map_name"]),
                        fallback_start + item[0],
                    ),
                    item[0],
                ),
            )
        )
    return result


def build_relations(
    devices: list[dict[str, str]], points: list[DigitPoint],
    switch_aliases: dict[str, str] | None = None,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    relations: list[dict[str, Any]] = []
    track_names = {device["map_norm"] for device in devices
                   if device["map_type"] == "track"}
    exact_track_bases = {
        canonical_name(point.name).rsplit("-", 1)[0]
        for point in points
        if canonical_name(point.name).rsplit("-", 1)[-1] in {"H", "B", "QH", "QB"}
    }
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
            elif map_type == "switch" and re.fullmatch(r"[A-Z]*\d+", normalized):
                position_source = (switch_aliases or {}).get(normalized, normalized)
                position_point = re.sub(r"<[^>]*>", "", point.name) if switch_aliases else point.name
                is_occupancy = digit_norm.endswith(("-QH", "-QB"))
                match_name = normalized if is_occupancy else position_source
                match_point = point.name if is_occupancy else position_point
                # Tip/frog indications are separate subcomponents, not the
                # complete turnout indication (e.g. 1/3-L versus 1尖-L).
                component_point = name_base(match_point).endswith(("尖", "心"))
                if not component_point and match_name in switch_numbers(match_point):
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
                elif (normalized.endswith("DG") and len(normalized) > 2
                      and normalized not in exact_track_bases
                      and normalized[:-2] not in track_names
                      and digit_norm in {normalized[:-2] + "-QH", normalized[:-2] + "-QB"}):
                    # Some CSM exports omit only the terminal DG in occupancy
                    # names, e.g. W2-W3DG -> W2-W3-QH. Keep the whole section
                    # identity and prefer its exact configured indication set.
                    matched = True
                    relation_family = "track"
                    relation_suffix = digit_norm.rsplit("-", 1)[-1]
                    match_rule = "track_occupancy_terminal_dg_omitted"
                    primary = True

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
            "map_function_type": rows[0].get("map_function_type", 0),
            "map_attach": rows[0].get("map_attach", 0),
            "primary_bit_positions": ",".join(map(str, positions)),
            "primary_digit_names": ",".join(digit_names),
            "status": (
                "matched_primary"
                if positions else rows[0]["status"]
            ),
        })
    return result


def _read_condll(path: str | Path) -> tuple[dict[str, str], dict[str, list[dict[str, Any]]]]:
    """Read the station CONDLL sections used for element cross-checking.

    Device references use ``name;isLogic;address``; logical operands use
    ``name;invert;isLogic;address``. The address of a
    logical reference is deliberately kept as a logic index, rather than
    being compared with a Digit AD number.
    """
    path = Path(path)
    raw = path.read_bytes()
    try:
        text = raw.decode("utf-8-sig")
    except UnicodeDecodeError:
        text = raw.decode("gb18030")
    overview: dict[str, str] = {}
    rows: dict[str, list[dict[str, Any]]] = {}
    section = ""
    for line_number, raw_line in enumerate(text.splitlines(), 1):
        line = raw_line.strip()
        if line.startswith("[") and line.endswith("]"):
            section = line
            rows.setdefault(section, [])
            continue
        if section == "[概述]" and "=" in line:
            key, value = line.split("=", 1)
            overview[key.strip()] = value.strip()
            continue
        if section not in {"[道岔]", "[信号机]", "[无岔区段]", "[逻辑开关量]"}:
            continue
        if "=" not in line:
            continue
        key, body = line.split("=", 1)
        if not key.strip().isdigit():
            continue
        cells = body.split(",")
        if section in {"[道岔]", "[信号机]"}:
            start = 2
            device_name = cells[1].strip() if len(cells) > 1 else ""
        elif section == "[逻辑开关量]":
            start = 3
            device_name = cells[0].strip() if cells else ""
        else:
            start = 1
            device_name = ""
        refs: list[dict[str, Any]] = []
        for cell in cells[start:]:
            parts = [value.strip() for value in cell.split(";")]
            if len(parts) < 3 or not parts[0] or parts[-1] == "65535":
                continue
            try:
                is_logic = int(parts[1]) if len(parts) == 3 else int(parts[2])
                address = int(parts[-1])
            except ValueError:
                continue
            refs.append({
                "name": parts[0],
                "is_logic": is_logic,
                "address": address,
                "inverted": parts[1] == "1" if len(parts) == 4 else False,
                "line": line_number,
            })
        if section == "[无岔区段]" and refs:
            # The section has no explicit element name; its QH/QB or H/B
            # reference carries the map-facing section name.
            device_name = refs[0]["name"].rsplit("-", 1)[0]
        rows[section].append({
            "key": int(key), "name": device_name, "refs": refs,
            "line": line_number,
            "operator": cells[1].strip() if section == "[逻辑开关量]" and len(cells) > 1 else "",
        })
    return overview, rows


def build_element_mapping(
    devices: list[dict[str, Any]],
    relations: list[dict[str, Any]],
    summaries: list[dict[str, Any]],
    digit_path: str | Path,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]], dict[str, Any]]:
    """Create UI-ready map/Digit/CONDLL mapping rows and audit issues."""
    digit_file = Path(digit_path)
    # The exact station-prefixed filename is preferred, while a generic
    # CONDLL.ini remains a valid fallback for other stations.
    condll_path = _find_condll_path(digit_file)
    overview: dict[str, str] = {}
    condll_rows: dict[str, list[dict[str, Any]]] = {}
    if condll_path is not None:
        overview, condll_rows = _read_condll(condll_path)
    logic_by_index = {row["key"] - 1: row for row in condll_rows.get("[逻辑开关量]", [])}

    def describe_logic(map_type: str, name: str, refs: list[dict[str, Any]],
                       primary: list[dict[str, Any]]) -> str:
        occupancy = [row for row in primary if row["relation_suffix"] in {"QH", "QB"}]
        direct_names = {canonical_name(row["digit_name"]) for row in occupancy}
        definitions = [logic_by_index.get(ref["address"]) for ref in refs]
        formulas: list[str] = []
        condition_sets: list[set[str]] = []
        for ref, definition in zip(refs, definitions):
            if definition is None or canonical_name(definition["name"]) != canonical_name(ref["name"]):
                formulas.append(ref["name"] + "（未找到对应逻辑定义）")
                continue
            operands = definition["refs"]
            operator = {"0": "", "1": " 且 ", "2": " 或 ", "3": " 异或 "}.get(definition["operator"])
            if operator is None:
                formulas.append(ref["name"] + "（暂不解释此逻辑运算）")
                continue
            if definition["operator"] == "0":
                operands = operands[:1]
            formulas.append(ref["name"] + " = " + operator.join(
                ("非 " if operand["inverted"] else "") + operand["name"] for operand in operands))
            # Describe an omitted position condition only when every operand
            # is a direct, non-inverted input to an AND expression.
            if (definition["operator"] == "1" and operands
                    and all(not operand["is_logic"] and not operand["inverted"] for operand in operands)
                    and any(canonical_name(operand["name"]) in direct_names for operand in operands)):
                extra = {operand["name"] for operand in operands
                         if canonical_name(operand["name"]) not in direct_names}
                if extra and all(canonical_name(value).endswith("-L") for value in extra):
                    condition_sets.append(extra)
        if (map_type == "switch" and len(condition_sets) == len(refs)
                and condition_sets and all(value == condition_sets[0] for value in condition_sets)):
            conditions = "、".join(value[:-2] + "号道岔定位（" + value + "=1）"
                                  for value in sorted(condition_sets[0]))
            explanation = (
                f"{name}号道岔：回放未检查{conditions}这一附加条件。\n"
                f"配置要求：区段红光/白光码位有效，并且满足{conditions}，才输出对应显示。\n"
                "当前回放：直接读取 " + "、".join(row["digit_name"] for row in occupancy) + "，未叠加上述定位条件。\n"
                "可能影响：定位条件不成立时，回放仍可能显示红光/白光，与CONDLL计算结果不同。"
            )
        else:
            explanation = (
                f"要素{name}：回放未计算CONDLL配置的逻辑条件。\n"
                "配置要求：使用 " + "、".join(ref["name"] for ref in refs) + " 的运算结果。\n"
                "当前回放：读取Digit直接码位，未执行下列逻辑公式；显示结果可能不同。"
            )
        return explanation + "\n配置公式：" + "；".join(formulas) + "\n此项是配置差异提示，未据此认定某一帧已显示错误。"

    grouped: dict[tuple[str, str, str], list[dict[str, Any]]] = {}
    for relation in relations:
        grouped.setdefault(
            (relation["map_type"], relation["map_code"], relation["map_name"]),
            [],
        ).append(relation)

    def find_condll_row(map_type: str, map_name: str, generated: list[dict[str, Any]]) -> dict[str, Any] | None:
        section = {"signal": "[信号机]", "switch": "[道岔]", "track": "[无岔区段]"}[map_type]
        candidates = condll_rows.get(section, [])
        generated_names = {canonical_name(row["digit_name"]) for row in generated
                           if row["is_primary"] and not row.get("qualifier")}
        exact = [row for row in candidates if canonical_name(row["name"]) == canonical_name(map_name)]
        if exact:
            return exact[0]
        # Track rows frequently omit the terminal DG in their configured
        # QH/QB name (e.g. 11-QH for map element 11DG).
        for row in candidates if map_type == "track" else []:
            if generated_names.intersection(canonical_name(ref["name"]) for ref in row["refs"]):
                return row
        return None

    mapping_rows: list[dict[str, Any]] = []
    issues: list[dict[str, Any]] = []
    for summary in summaries:
        key = (summary["map_type"], summary["map_code"], summary["map_name"])
        generated = grouped.get(key, [])
        primary = [row for row in generated if row["is_primary"] and not row.get("qualifier")]
        condll = find_condll_row(summary["map_type"], summary["map_name"], generated)
        condll_refs = condll["refs"] if condll else []
        condll_physical = [ref for ref in condll_refs if not ref["is_logic"]]
        condll_logic = [ref for ref in condll_refs if ref["is_logic"]]
        generated_by_name: dict[str, list[dict[str, Any]]] = {}
        for row in generated:
            if not row.get("qualifier"):
                generated_by_name.setdefault(canonical_name(row["digit_name"]), []).append(row)
        physical_missing = [ref for ref in condll_physical
                            if canonical_name(ref["name"]) not in generated_by_name]
        address_mismatches = [
            f"{ref['name']}: CONDLL AD={ref['address']}，Digit AD="
            + "/".join(str(row["digit_ad"]) for row in generated_by_name[canonical_name(ref["name"])])
            for ref in condll_physical
            if canonical_name(ref["name"]) in generated_by_name
            and {int(row["digit_ad"]) for row in generated_by_name[canonical_name(ref["name"]) ]} != {ref["address"]}
        ]
        generated_extra = sorted({row["digit_name"] for row in primary
                                  if canonical_name(row["digit_name"]) not in
                                  {canonical_name(ref["name"]) for ref in condll_refs}})
        if condll_path is None:
            mapping_status = "未核验"
            mapping_note = "已生成Digit映射；同目录没有对应CONDLL.ini，未核验配置一致性"
        elif condll is None:
            mapping_status = "未找到CONDLL"
            mapping_note = "CONDLL中没有找到该要素的对应条目"
            issues.append({
                "time": "", "severity": "warning", "category": "要素未找到CONDLL",
                "point": "", "device_name": summary["map_name"],
                "detail": f"{summary['map_type']} {summary['map_name']} 未找到CONDLL对应条目",
            })
        elif physical_missing or address_mismatches:
            mapping_status = "物理码位不一致"
            mapping_note = "；".join(
                (["CONDLL物理引用未映射：" + ",".join(ref["name"] for ref in physical_missing)]
                 if physical_missing else []) + address_mismatches
            )
            issues.append({
                "time": "", "severity": "warning", "category": "CONDLL物理码位不一致",
                "point": ",".join(ref["name"] for ref in physical_missing),
                "device_name": summary["map_name"], "detail": mapping_note,
            })
        elif condll_logic:
            mapping_status = "未应用逻辑条件"
            mapping_note = describe_logic(summary["map_type"], summary["map_name"], condll_logic, primary)
            issues.append({
                "time": "", "severity": "warning", "category": (
                    "道岔占用未应用CONDLL条件" if summary["map_type"] == "switch"
                    else "回放未应用CONDLL逻辑条件"),
                "point": ",".join(ref["name"] for ref in condll_logic),
                "device_name": summary["map_name"], "detail": mapping_note,
            })
        else:
            mapping_status = "物理引用覆盖（有补充）" if generated_extra else "一致"
            mapping_note = (
                f"程序主映射{len(primary)}项；CONDLL引用{len(condll_refs)}项"
                + ("；程序额外主映射：" + ",".join(generated_extra) if generated_extra else "；名称与AD均一致")
            )
        if not primary:
            mapping_status = "缺少主映射"
            mapping_note += "；未找到可用于回放的主状态码位"
            issues.append({
                "time": "", "severity": "warning", "category": "要素缺少主映射",
                "point": "", "device_name": summary["map_name"], "detail": mapping_note,
            })
        # Keep device identity on audit issues for reliable map navigation.
        for issue in issues:
            if "object_code" not in issue:
                issue.update(object_code=summary["map_code"], object_name=summary["map_name"],
                             element_type=summary["map_type"])
        mapping_rows.append({
            "element_type": summary["map_type"],
            "element_code": summary["map_code"],
            "element_name": summary["map_name"],
            "map_function_type": summary.get("map_function_type", ""),
            "map_attach": summary.get("map_attach", ""),
            "relation_count": summary["relation_count"],
            "primary_count": len(primary),
            "primary_digit_names": ",".join(row["digit_name"] for row in primary),
            "primary_bit_positions": ",".join(str(row["digit_bit_position"]) for row in primary),
            "primary_digit_addresses": ",".join(str(row["digit_ad"]) for row in primary),
            "condll_names": ",".join(ref["name"] for ref in condll_physical),
            "condll_logic_names": ",".join(ref["name"] for ref in condll_logic),
            "condll_ref_count": len(condll_refs),
            "condll_references": ",".join(f"{ref['name']}={'逻辑索引' if ref['is_logic'] else 'AD'}:{ref['address']}" for ref in condll_refs),
            "condll_source_line": condll["line"] if condll else "",
            "mapping_status": mapping_status,
            "mapping_note": mapping_note,
        })

    expected_logic_count = overview.get("逻辑开关量数目", "")
    actual_logic_count = len(condll_rows.get("[逻辑开关量]", []))
    if expected_logic_count.isdigit() and int(expected_logic_count) != actual_logic_count:
        issues.append({
            "time": "", "severity": "warning", "category": "CONDLL逻辑量数量不一致",
            "point": "", "device_name": "",
            "detail": f"概述声明{expected_logic_count}项，实际[逻辑开关量]有{actual_logic_count}项",
        })
    report = {
        "condll": str(condll_path.resolve()) if condll_path else "",
        "source_station": overview.get("站名", ""),
        "devices": len(mapping_rows),
        "relations": len(relations),
        "matched": sum(row["mapping_status"] == "一致" for row in mapping_rows),
        "covered_with_extras": sum(row["mapping_status"] == "物理引用覆盖（有补充）" for row in mapping_rows),
        "logic_occupancy": sum(row["mapping_status"] == "未应用逻辑条件" for row in mapping_rows),
        "unmatched": sum(row["mapping_status"] == "未找到CONDLL" for row in mapping_rows),
        "issues": len(issues),
    }
    return mapping_rows, issues, report


def generate(
    map_path: str | Path,
    digit_path: str | Path,
    station_prefix: str,
    output_dir: str | Path,
) -> dict[str, Any]:
    devices = order_map_devices(load_map_devices(map_path, station_prefix), digit_path)
    points = load_digit(digit_path)
    relations, summaries = build_relations(devices, points, load_switch_aliases(digit_path))
    output = Path(output_dir)
    write_csv(
        output / "map_digit_relations.csv",
        relations,
        [
            "map_type", "map_code", "map_name", "map_norm", "map_function_type", "map_attach", "relation_family",
            "relation_suffix", "qualifier", "is_primary", "digit_index",
            "digit_bit_position", "digit_ad", "digit_name", "digit_norm",
            "digit_type", "digit_unit", "match_rule",
        ],
    )
    write_csv(
        output / "map_primary_relations.csv",
        [row for row in relations if row["is_primary"]],
        [
            "map_type", "map_code", "map_name", "map_function_type", "map_attach", "relation_family",
            "relation_suffix", "qualifier", "digit_index",
            "digit_bit_position", "digit_ad", "digit_name", "digit_type",
            "digit_unit", "match_rule",
        ],
    )
    write_csv(
        output / "map_device_summary.csv",
        summaries,
        [
            "map_type", "map_code", "map_name", "map_norm", "map_function_type", "map_attach", "relation_count",
            "primary_count", "all_bit_positions", "primary_bit_positions",
            "primary_digit_names", "status",
        ],
    )
    compact_fields = [
        "map_type", "map_name", "map_codes", "map_function_type", "map_attach", "primary_bit_positions",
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
            "map_type", "map_code", "map_name", "map_norm", "map_function_type", "map_attach", "relation_count",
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
