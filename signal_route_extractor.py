#!/usr/bin/env python3
"""
从 signal-data-service 或 signal-forward-server TDCS 日志、码位表和
铁路平面图 .map 中提取信号/道岔/轨道电路状态变化，并推断进路。

只使用 Python 标准库。PostgreSQL 密码从 --pg-password 或环境变量
SIGNAL_PG_PASSWORD 读取，不会写入输出文件。

示例：
  python signal_route_extractor.py \
    --log "signal-data-service (1).log" \
    --map "0923483.map" \
    --station-code 092348308 \
    --pg-host 10.0.1.187 --pg-db teee_signal_dc --pg-user postgres \
    --output-dir signal_route_output
"""

from __future__ import annotations

import argparse
import base64
import configparser
import csv
import getpass
import hashlib
import hmac
import json
import os
import re
import socket
import sqlite3
import struct
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import defaultdict, deque
from dataclasses import dataclass, field
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any, Iterable, Optional


LOG_RE = re.compile(
    r"^(?P<time>\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3}).*?"
    r"replayYDSignal stationCode:\s*(?P<station>\d+)\s*,\s*hex:\s*(?P<hex>[0-9a-fA-F ]+)"
)
STATION_RE = re.compile(r"replayYDSignal stationCode:\s*(\d+)")
TDCS_CACHE_RE = re.compile(
    r"^(?P<time>\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3}).*?"
    r"update cache\.\s*staCode:\s*(?P<station>\d+)\s*,\s*"
    r"lightValueMap:\s*(?P<lights>\{.*?\})\s*,\s*"
    r"switchValueMap:\s*(?P<switches>\{.*?\})\s*,\s*"
    r"railValueMap:\s*(?P<rails>\{.*?\})"
    r"(?:\s*,\s*switchOccupyMap:\s*(?P<switch_occupies>\{.*?\}))?(?:\s*,?\s*$)"
)
TDCS_STATION_RE = re.compile(r"update cache\.\s*staCode:\s*(\d+)")
SAFE_IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
HISTORY_SIGNAL_PATH = "/jdf/signal/getHistorySignalData"
HISTORY_SIGNAL_MAX_SPAN_SECONDS = 2 * 60 * 60
DEFAULT_HISTORY_SIGNAL_URL = "http://lsp.teeechina.com:19113"

SIGNAL_LABEL = {3: "开放", 4: "关闭"}
TDCS_SIGNAL_LABEL = {1: "关闭", 2: "开放", 3: "开放", 4: "关闭"}
RAW_SIGNAL_NORMALIZED_STATE = {1: 4, 2: 3, 3: 3, 4: 4}
SWITCH_LABEL = {2: "定位", 3: "反位", 4: "转换中/四开"}
TRACK_LABEL = {0: "空闲/常态", 1: "占用", 2: "锁闭且空闲"}
MAX_CASCADE_OPENING_GAP_SECONDS = 5.0
SIGNAL_RAPID_TOGGLE_WINDOW_SECONDS = 5.0


def should_emit_device_state(prior: Optional[int], value: int) -> bool:
    return prior is None or prior != value


def iso(dt: Optional[datetime]) -> str:
    return dt.isoformat(sep=" ", timespec="milliseconds") if dt else ""


def split_csv(value: Any) -> list[str]:
    if value is None:
        return []
    return [x.strip() for x in str(value).split(",") if x.strip()]


def parse_time(value: str) -> datetime:
    return datetime.strptime(value, "%Y-%m-%d %H:%M:%S.%f")


def parse_java_value_map(value: str) -> dict[str, int]:
    """Parse Java Map.toString() output used by TDCS cache log records."""
    text = value.strip()
    if text.startswith("{") and text.endswith("}"):
        text = text[1:-1]
    if not text.strip():
        return {}
    result: dict[str, int] = {}
    for item in text.split(", "):
        if "=" not in item:
            continue
        name, raw_value = item.rsplit("=", 1)
        try:
            result[name.strip()] = int(raw_value.strip())
        except ValueError:
            continue
    return result


def _history_signal_records(payload: Any, station_code: str) -> list[dict[str, Any]]:
    """展开历史信号接口的 data/dataList 两种响应形态。"""
    data = payload.get("data") if isinstance(payload, dict) else None
    if isinstance(data, dict):
        data = data.get("records", data.get("dataList", data.get("list", [])))
    if not isinstance(data, list):
        return []
    records: list[dict[str, Any]] = []
    for item in data:
        if not isinstance(item, dict):
            continue
        children = item.get("dataList")
        if isinstance(children, list):
            group_station = str(item.get("staCode") or station_code)
            for child in children:
                if isinstance(child, dict):
                    record = dict(child)
                    record.setdefault("staCode", group_station)
                    records.append(record)
        else:
            record = dict(item)
            record.setdefault("staCode", station_code)
            records.append(record)
    return records


def _history_timestamp(record: dict[str, Any]) -> int | float | None:
    for key in ("time", "timeStamp", "timestamp", "ver_no", "ts", "timeSec"):
        value = record.get(key)
        if value in (None, ""):
            continue
        try:
            timestamp = float(value)
        except (TypeError, ValueError):
            continue
        if timestamp > 10_000_000_000:
            timestamp /= 1000.0
        return int(timestamp) if timestamp.is_integer() else timestamp
    return None


def _history_map(record: dict[str, Any], *keys: str) -> dict[str, int]:
    for key in keys:
        value = record.get(key)
        if isinstance(value, str):
            try:
                value = json.loads(value)
            except json.JSONDecodeError:
                value = None
        if isinstance(value, dict):
            result: dict[str, int] = {}
            for name, raw in value.items():
                try:
                    result[str(name)] = int(raw)
                except (TypeError, ValueError):
                    continue
            return result
    return {}


def _history_response_succeeded(payload: Any) -> bool:
    """Handle deployments where ``code=200`` is paired with ``success=false``."""
    if not isinstance(payload, dict):
        return False
    code = payload.get("code")
    if code in (0, "0", 200, "200"):
        return True
    if code not in (None, ""):
        return False
    return payload.get("success") is not False


def load_history_signal_endpoints(config_path: Path | None = None) -> list[dict[str, str]]:
    """Load configured bureau endpoints for the history-signal selector."""
    if config_path is not None:
        candidates = [Path(config_path)]
    else:
        candidates = [
            Path.cwd() / "config.ini",
            Path(__file__).resolve().parent / "config.ini",
            Path(sys.executable).resolve().parent / "config.ini",
        ]
    config_file = next((path for path in candidates if path.is_file()), None)
    if config_file is None:
        return [{
            "key": "gt_gw",
            "name": "广铁机务",
            "url": DEFAULT_HISTORY_SIGNAL_URL,
            "username": "",
            "password": "",
        }]

    config = configparser.ConfigParser(interpolation=None)
    config.read(str(config_file), encoding="utf-8")
    keys = []
    if config.has_section("Endpoints"):
        keys = [
            value.strip()
            for value in config.get("Endpoints", "list", fallback="").split(",")
            if value.strip()
        ]
    if not keys:
        keys = [
            section.split(":", 1)[1]
            for section in config.sections()
            if section.startswith("Endpoint:")
        ]

    endpoints: list[dict[str, str]] = []
    for key in keys:
        section = "Endpoint:" + key
        if not config.has_section(section):
            continue
        url = config.get(section, "api_url", fallback="").strip().rstrip("/")
        if not url:
            continue
        endpoints.append({
            "key": key,
            "name": config.get(section, "box_name", fallback=key).strip() or key,
            "url": url,
            "username": config.get(section, "api_user", fallback="").strip(),
            "password": config.get(section, "api_password", fallback=""),
        })
    return endpoints or [{
        "key": "gt_gw",
        "name": "广铁机务",
        "url": DEFAULT_HISTORY_SIGNAL_URL,
        "username": "",
        "password": "",
    }]


def history_signal_time_chunks(
        start_ts: int, end_ts: int,
        max_span_seconds: int = HISTORY_SIGNAL_MAX_SPAN_SECONDS) -> list[tuple[int, int]]:
    """Split a history interval into contiguous requests of at most two hours."""
    start_ts, end_ts = int(start_ts), int(end_ts)
    max_span_seconds = int(max_span_seconds)
    if start_ts >= end_ts:
        raise ValueError("开始时间必须早于结束时间")
    if max_span_seconds <= 0:
        raise ValueError("分片时长必须大于 0")
    chunks: list[tuple[int, int]] = []
    chunk_start = start_ts
    while chunk_start < end_ts:
        chunk_end = min(chunk_start + max_span_seconds, end_ts)
        chunks.append((chunk_start, chunk_end))
        chunk_start = chunk_end
    return chunks


def history_signal_time_window(center: datetime, range_minutes: int) -> tuple[int, int]:
    """Convert a local center time and symmetric range into Unix seconds."""
    range_minutes = int(range_minutes)
    if range_minutes <= 0:
        raise ValueError("时间范围必须大于 0 分钟")
    delta = timedelta(minutes=range_minutes)
    return int((center - delta).timestamp()), int((center + delta).timestamp())


def history_signal_get_signature(url: str) -> str:
    """Match ``apiServerUtil.sign_get_param(url, None)`` for signed GETs."""
    value = str(url or "")
    content_path = value
    for marker in ("/jdf", "/common", "/auth"):
        position = value.find(marker)
        if position >= 0:
            content_path = value[position:]
            break
    content_path = (
        content_path.replace("/jdf", "")
        .replace("/common", "")
        .replace("/auth", "")
    )
    return hashlib.md5(content_path.encode("utf-8")).hexdigest()


def fetch_history_signal_data(
        api_url: str, station_code: str, start_ts: int, end_ts: int,
        timeout: float = 30.0, username: str = "", password: str = "") -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """调用信号回放接口；超过两小时的区间自动分片并合并。"""
    api_url = str(api_url or "").strip().rstrip("/")
    if not api_url:
        raise ValueError("信号回放接口地址不能为空")
    if api_url.endswith(HISTORY_SIGNAL_PATH):
        endpoint = api_url
    else:
        endpoint = api_url + HISTORY_SIGNAL_PATH
    station_code = str(station_code).strip()
    if len(station_code) != 7 or not station_code.isdigit():
        raise ValueError("信号回放接口需要7位数字站码")
    start_ts, end_ts = int(start_ts), int(end_ts)
    chunks = history_signal_time_chunks(start_ts, end_ts)
    headers = {
        "Content-Type": "application/json",
        "appCode": "teee",
    }
    if username and password:
        normalized_password = password.strip()
        if not re.fullmatch(r"[0-9a-fA-F]{32}", normalized_password):
            normalized_password = hashlib.md5(normalized_password.encode("utf-8")).hexdigest()
        parsed_endpoint = urllib.parse.urlsplit(endpoint)
        api_root = urllib.parse.urlunsplit((
            parsed_endpoint.scheme, parsed_endpoint.netloc, "", "", ""
        ))
        login_url = api_root + "/auth/login?" + urllib.parse.urlencode({
            "username": username,
            "password": normalized_password,
        })
        login_payload = {"t": int(time.time())}
        # auth/login 使用 POST 签名；与项目其它接口保持相同的
        # sorted-key + urlencode 规则，而不是只发送空 JSON。
        login_signature_source = urllib.parse.urlencode(
            {"sign": str(login_payload["t"])}
        ).replace("sign=", "", 1)
        login_headers = {
            "Accept": "application/json",
            "Content-Type": "application/json",
            "appCode": "teee",
            "Signature": hashlib.md5(
                login_signature_source.encode("utf-8")
            ).hexdigest(),
        }
        login_request = urllib.request.Request(
            login_url,
            data=json.dumps(login_payload, ensure_ascii=False).encode("utf-8"),
            headers=login_headers,
            method="POST",
        )
        try:
            with urllib.request.urlopen(login_request, timeout=float(timeout)) as login_response:
                login_result = json.loads(login_response.read().decode("utf-8-sig"))
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", "replace")[:500]
            suffix = f": {detail}" if detail else ""
            raise ValueError(
                f"信号回放接口登录失败 HTTP {exc.code}{suffix}"
            ) from exc
        except (urllib.error.URLError, TimeoutError) as exc:
            raise ValueError(f"信号回放接口登录失败: {exc}") from exc
        if not _history_response_succeeded(login_result):
            raise ValueError(f"信号回放接口登录失败: {login_result}")
        login_data = login_result.get("data") or {}
        token = (
            login_result.get("token")
            or login_result.get("authorization")
            or login_data.get("token")
            or login_data.get("authorization")
            or login_data.get("accessToken")
        )
        if not token:
            raise ValueError("信号回放接口登录未返回 token")
        headers["Authorization"] = "Bearer " + str(token)
        if login_data.get("tenantId"):
            headers["tenant_id"] = str(login_data["tenantId"])

    payloads: list[dict[str, Any]] = []
    records: list[dict[str, Any]] = []
    for chunk_start, chunk_end in chunks:
        params = {
            "t": str(int(time.time())),
            "staCode": station_code,
            "startTs": str(chunk_start),
            "endTs": str(chunk_end),
        }
        url = endpoint + "?" + urllib.parse.urlencode(params)
        # 签名必须覆盖完整 query；每个分片的 t/startTs/endTs 都不同。
        request_headers = dict(headers)
        request_headers["Signature"] = history_signal_get_signature(url)
        request = urllib.request.Request(url, headers=request_headers)
        try:
            with urllib.request.urlopen(request, timeout=float(timeout)) as response:
                payload = json.loads(response.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", "replace")
            raise ValueError(
                f"信号回放接口分片 {chunk_start}-{chunk_end} HTTP {exc.code}: {detail[:500]}"
            ) from exc
        except (urllib.error.URLError, TimeoutError) as exc:
            raise ValueError(
                f"信号回放接口分片 {chunk_start}-{chunk_end} 连接失败: {exc}"
            ) from exc
        if not _history_response_succeeded(payload):
            raise ValueError(
                f"信号回放接口分片 {chunk_start}-{chunk_end} 返回失败: {payload}"
            )
        payloads.append(payload)
        records.extend(_history_signal_records(payload, station_code))

    normalized: list[dict[str, Any]] = []
    for record in records:
        timestamp = _history_timestamp(record)
        if timestamp is None:
            continue
        normalized.append({
            "time": timestamp,
            "staCode": str(record.get("staCode") or station_code),
            "lightValueMap": _history_map(record, "lightValueMap", "lightValMap", "signalValueMap", "signalValMap"),
            "switchValueMap": _history_map(record, "switchValueMap", "switchValMap"),
            "railValueMap": _history_map(record, "railValueMap", "railwayValMap", "railValMap"),
            "switchOccupyMap": _history_map(record, "switchOccupyMap", "switchOccupyValMap"),
        })
    unique_records: dict[str, dict[str, Any]] = {}
    for record in normalized:
        identity = json.dumps(record, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
        unique_records.setdefault(identity, record)
    normalized = sorted(
        unique_records.values(),
        key=lambda item: (float(item["time"]), str(item["staCode"])),
    )
    if not normalized:
        raise ValueError("信号回放接口未返回有效状态快照")
    if len(payloads) == 1:
        response_payload = payloads[0]
    else:
        response_payload = {
            "success": True,
            "batched": True,
            "startTs": start_ts,
            "endTs": end_ts,
            "chunkCount": len(payloads),
            "responses": payloads,
        }
    return normalized, response_payload


def write_history_signal_inputs(
        records: list[dict[str, Any]], output_dir: Path,
        station_code: str, response: dict[str, Any] | None = None) -> tuple[Path, Path]:
    """把接口记录转换为现有 TDCS 解析器可读的临时日志和码位缓存。"""
    api_dir = Path(output_dir) / ".signal_api"
    api_dir.mkdir(parents=True, exist_ok=True)
    log_path = api_dir / "history_signal.log"
    code_map: dict[str, dict[str, list[str]]] = {}
    lines: list[str] = []
    for record in records:
        station = str(record.get("staCode") or station_code)
        timestamp = float(record["time"])
        dt = datetime.fromtimestamp(timestamp)
        time_text = dt.strftime("%Y-%m-%d %H:%M:%S.%f")[:-3]
        signal_map = record.get("lightValueMap", {})
        switch_map = record.get("switchValueMap", {})
        rail_map = record.get("railValueMap", {})
        occupy_map = record.get("switchOccupyMap", {})
        station_entry = code_map.setdefault(station, {"2": [], "3": [], "12": []})
        for name in signal_map:
            if name not in station_entry["3"]:
                station_entry["3"].append(name)
        for name in switch_map:
            if name not in station_entry["2"]:
                station_entry["2"].append(name)
        for name in rail_map:
            if name not in station_entry["12"]:
                station_entry["12"].append(name)

        def java_map(values: dict[str, int]) -> str:
            return "{" + ", ".join(f"{name}={value}" for name, value in values.items()) + "}"

        lines.append(
            f"{time_text} update cache. staCode: {station}, "
            f"lightValueMap: {java_map(signal_map)}, "
            f"switchValueMap: {java_map(switch_map)}, "
            f"railValueMap: {java_map(rail_map)}, "
            f"switchOccupyMap: {java_map(occupy_map)}"
        )
    log_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    code_map_path = api_dir / "code_map_cache.json"
    code_map_path.write_text(json.dumps(code_map, ensure_ascii=False, indent=2), encoding="utf-8")
    if response is not None:
        (api_dir / "history_signal_response.json").write_text(
            json.dumps(response, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    return log_path, code_map_path


def code_maps_from_history_records(
        records: Iterable[dict[str, Any]], fallback_station: str = "") -> dict[str, dict[int, list[str]]]:
    """Build analyzer code maps directly from history snapshot map keys.

    History responses already carry the device names, so API mode must not
    depend on the PostgreSQL code-map tables or on a generated cache file.
    """
    result: dict[str, dict[int, list[str]]] = {}
    for record in records:
        station = str(record.get("staCode") or fallback_station).strip()
        if not station:
            continue
        entry = result.setdefault(station, {2: [], 3: [], 12: []})
        for type_id, field in (
                (3, "lightValueMap"), (2, "switchValueMap"), (12, "railValueMap")):
            values = record.get(field) or {}
            if not isinstance(values, dict):
                continue
            for name in values:
                name = str(name).strip()
                if name and name not in entry[type_id]:
                    entry[type_id].append(name)
    return result


def normalize_tdcs_signal_value(value: int) -> int:
    """按原始灯色值统一归一化：1/4=关闭，2/3=开放。"""
    return RAW_SIGNAL_NORMALIZED_STATE.get(value, 0)


def write_csv(path: Path, rows: list[dict[str, Any]], fields: list[str]) -> None:
    with path.open("w", encoding="utf-8-sig", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=fields, extrasaction="ignore")
        writer.writeheader()
        for row in rows:
            writer.writerow({k: row.get(k, "") for k in fields})


class PgError(RuntimeError):
    pass


class SimplePostgres:
    """够用的 PostgreSQL v3 简单查询客户端，支持 SCRAM/MD5/明文认证。"""

    def __init__(self, host: str, port: int, database: str, user: str, password: str,
                 timeout: float = 10.0):
        self.host, self.port = host, port
        self.database, self.user, self.password = database, user, password
        self.timeout = timeout
        self.sock: Optional[socket.socket] = None

    def _recv_exact(self, count: int) -> bytes:
        assert self.sock is not None
        chunks: list[bytes] = []
        left = count
        while left:
            part = self.sock.recv(left)
            if not part:
                raise PgError("PostgreSQL 连接意外关闭")
            chunks.append(part)
            left -= len(part)
        return b"".join(chunks)

    def _message(self) -> tuple[bytes, bytes]:
        kind = self._recv_exact(1)
        size = struct.unpack("!I", self._recv_exact(4))[0]
        return kind, self._recv_exact(size - 4)

    def _send(self, kind: bytes, body: bytes) -> None:
        assert self.sock is not None
        self.sock.sendall(kind + struct.pack("!I", len(body) + 4) + body)

    @staticmethod
    def _error(body: bytes) -> str:
        parts = body.rstrip(b"\0").split(b"\0")
        return "; ".join(p[1:].decode("utf-8", "replace") for p in parts if len(p) > 1)

    def connect(self) -> None:
        self.sock = socket.create_connection((self.host, self.port), self.timeout)
        params = (
            b"user\0" + self.user.encode() + b"\0database\0" + self.database.encode()
            + b"\0client_encoding\0UTF8\0application_name\0signal_route_extractor\0\0"
        )
        self.sock.sendall(struct.pack("!II", len(params) + 8, 196608) + params)
        scram: dict[str, Any] = {}
        while True:
            kind, body = self._message()
            if kind == b"R":
                auth = struct.unpack("!I", body[:4])[0]
                if auth == 0:
                    continue
                if auth == 3:
                    self._send(b"p", self.password.encode() + b"\0")
                elif auth == 5:
                    salt = body[4:8]
                    inner = hashlib.md5((self.password + self.user).encode()).hexdigest().encode()
                    digest = hashlib.md5(inner + salt).hexdigest().encode()
                    self._send(b"p", b"md5" + digest + b"\0")
                elif auth == 10:
                    mechanisms = body[4:].rstrip(b"\0").split(b"\0")
                    if b"SCRAM-SHA-256" not in mechanisms:
                        raise PgError("服务器未提供 SCRAM-SHA-256 认证")
                    nonce = base64.b64encode(os.urandom(18)).decode()
                    bare = f"n={self.user.replace('=', '=3D').replace(',', '=2C')},r={nonce}"
                    first = "n,," + bare
                    scram.update(nonce=nonce, bare=bare, first=first)
                    payload = b"SCRAM-SHA-256\0" + struct.pack("!I", len(first)) + first.encode()
                    self._send(b"p", payload)
                elif auth == 11:
                    server_first = body[4:].decode()
                    attrs = dict(x.split("=", 1) for x in server_first.split(","))
                    if not attrs.get("r", "").startswith(scram["nonce"]):
                        raise PgError("SCRAM 服务端 nonce 校验失败")
                    salt = base64.b64decode(attrs["s"])
                    iterations = int(attrs["i"])
                    final_no_proof = f"c=biws,r={attrs['r']}"
                    auth_message = f"{scram['bare']},{server_first},{final_no_proof}"
                    salted = hashlib.pbkdf2_hmac("sha256", self.password.encode(), salt, iterations)
                    client_key = hmac.new(salted, b"Client Key", hashlib.sha256).digest()
                    stored_key = hashlib.sha256(client_key).digest()
                    signature = hmac.new(stored_key, auth_message.encode(), hashlib.sha256).digest()
                    proof = bytes(a ^ b for a, b in zip(client_key, signature))
                    server_key = hmac.new(salted, b"Server Key", hashlib.sha256).digest()
                    scram["server_sig"] = hmac.new(server_key, auth_message.encode(), hashlib.sha256).digest()
                    final = final_no_proof + ",p=" + base64.b64encode(proof).decode()
                    self._send(b"p", final.encode())
                elif auth == 12:
                    attrs = dict(x.split("=", 1) for x in body[4:].decode().split(",") if "=" in x)
                    if "e" in attrs:
                        raise PgError("SCRAM 认证失败: " + attrs["e"])
                    if base64.b64decode(attrs.get("v", "")) != scram.get("server_sig"):
                        raise PgError("SCRAM 服务端签名校验失败")
                else:
                    raise PgError(f"不支持的 PostgreSQL 认证方式: {auth}")
            elif kind == b"E":
                raise PgError(self._error(body))
            elif kind == b"Z":
                return

    def query(self, sql: str) -> list[dict[str, Optional[str]]]:
        if not self.sock:
            self.connect()
        self._send(b"Q", sql.encode("utf-8") + b"\0")
        columns: list[str] = []
        rows: list[dict[str, Optional[str]]] = []
        while True:
            kind, body = self._message()
            if kind == b"T":
                count = struct.unpack("!H", body[:2])[0]
                pos = 2
                columns = []
                for _ in range(count):
                    end = body.index(b"\0", pos)
                    columns.append(body[pos:end].decode("utf-8", "replace"))
                    pos = end + 1 + 18
            elif kind == b"D":
                count = struct.unpack("!H", body[:2])[0]
                pos, values = 2, []
                for _ in range(count):
                    length = struct.unpack("!i", body[pos:pos + 4])[0]
                    pos += 4
                    if length == -1:
                        values.append(None)
                    else:
                        values.append(body[pos:pos + length].decode("utf-8", "replace"))
                        pos += length
                rows.append(dict(zip(columns, values)))
            elif kind == b"E":
                raise PgError(self._error(body))
            elif kind == b"Z":
                return rows

    def close(self) -> None:
        if self.sock:
            try:
                self._send(b"X", b"")
            finally:
                self.sock.close()
                self.sock = None


def normalize_log_paths(args: argparse.Namespace) -> list[Path]:
    raw = getattr(args, "logs", None)
    if not raw:
        raw = getattr(args, "log", None)
    values = [raw] if isinstance(raw, (str, Path)) else list(raw or [])
    paths = [Path(value) for value in values if str(value).strip()]
    if not paths:
        raise ValueError("至少需要选择一份信号日志")
    missing = [str(path) for path in paths if not path.is_file()]
    if missing:
        raise ValueError("信号日志不存在: " + ", ".join(missing))
    return paths


def filter_log_paths_for_station(log_paths: list[Path], encoding: str, station_prefix: str,
                                 output_dir: Path, signal_source: str = "auto") -> tuple[list[Path], dict[str, int]]:
    """Create compact, parseable logs containing only one 7-digit station group."""
    filtered_dir = output_dir / ".station_filtered_logs"
    filtered_dir.mkdir(parents=True, exist_ok=True)
    filtered_paths: list[Path] = []
    counts: dict[str, int] = {}
    for source_path in log_paths:
        suffix = hashlib.sha1(str(source_path.resolve()).encode("utf-8")).hexdigest()[:10]
        target_path = filtered_dir / f"{source_path.stem}_{station_prefix}_{suffix}.log"
        matched = 0
        with source_path.open("r", encoding=encoding, errors="replace") as source, \
                target_path.open("w", encoding=encoding, newline="") as target:
            for line in source:
                match = next((match for pattern in _station_patterns(signal_source)
                              if (match := pattern.search(line))), None)
                if match and match.group(1).startswith(station_prefix):
                    target.write(line)
                    matched += 1
        filtered_paths.append(target_path)
        counts[str(target_path)] = matched
    return filtered_paths, counts


def _station_patterns(signal_source: str):
    return tuple(pattern for source, pattern in (("yd", STATION_RE), ("tdcs", TDCS_STATION_RE))
                 if signal_source in ("auto", source))


def discover_station_codes(log_paths: Iterable[Path], encoding: str,
                           station_prefix: str = "", signal_source: str = "auto") -> list[str]:
    result: set[str] = set()
    for log_path in log_paths:
        with log_path.open("r", encoding=encoding, errors="replace") as fh:
            for line in fh:
                for pattern in _station_patterns(signal_source):
                    match = pattern.search(line)
                    if match and (not station_prefix or match.group(1).startswith(station_prefix)):
                        result.add(match.group(1))
    return sorted(result)


def iter_log_records(log_paths: list[Path], encoding: str, signal_source: str = "auto"):
    """Return all parseable records in timestamp order.

    原始轮转文件通常按时间有序，但经 ``extract_station_signal_logs.sh`` 拼接后的
    单一站场日志可能按文件名而非时间排列（例如凌晨片段被追加到当天末尾）。状态
    差分必须使用真实时序，否则全站回放会把后续道岔状态当成当前状态。
    """
    merged_records: list[tuple[datetime, int, int, str, str, Any]] = []

    def append_records(path: Path, source_index: int) -> None:
        with path.open("r", encoding=encoding, errors="replace") as fh:
            for line_number, line in enumerate(fh, 1):
                match = LOG_RE.search(line) if signal_source in ("auto", "yd") else None
                if match:
                    merged_records.append(
                        (parse_time(match.group("time")), source_index, line_number, line, "yd", match)
                    )
                    continue
                match = TDCS_CACHE_RE.search(line) if signal_source in ("auto", "tdcs") else None
                if match:
                    merged_records.append(
                        (parse_time(match.group("time")), source_index, line_number, line, "tdcs", match)
                    )

    for index, path in enumerate(log_paths):
        append_records(path, index)
    merged_records.sort(key=lambda item: (item[0], item[1], item[2]))
    yield from merged_records


def resolve_map_path(map_dir: Path | str, station_code: str) -> Path:
    """根据7位站码从地图目录定位 <站码>.map，必要时递归查找。"""
    station_code = str(station_code).strip()
    if len(station_code) != 7 or not station_code.isdigit():
        raise ValueError("站码必须是7位数字")
    root = Path(map_dir)
    if not root.is_dir():
        raise ValueError(f"地图文件夹不存在: {root}")
    exact = root / f"{station_code}.map"
    if exact.is_file():
        return exact
    matches = list(root.rglob(f"{station_code}.map"))
    if not matches:
        raise ValueError(f"地图文件夹中未找到 {station_code}.map")
    if len(matches) > 1:
        raise ValueError("找到多个同名地图，请缩小地图文件夹范围: " + ", ".join(str(x) for x in matches[:5]))
    return matches[0]


def normalize_code_map(raw: Any) -> dict[int, list[str]]:
    if isinstance(raw, str):
        raw = json.loads(raw)
    if not isinstance(raw, dict):
        raise ValueError("code_map_data 必须是 JSON 对象")
    result: dict[int, list[str]] = {}
    for key, value in raw.items():
        try:
            type_id = int(key)
        except (TypeError, ValueError):
            continue
        if not isinstance(value, list):
            continue
        names: list[str] = []
        for item in value:
            if isinstance(item, str):
                names.append(item.strip())
            elif isinstance(item, dict):
                name = item.get("name") or item.get("code") or item.get("signalName")
                names.append(str(name).strip() if name is not None else "")
            else:
                names.append(str(item).strip())
        result[type_id] = names
    return result


def merge_code_map(target: dict[str, dict[int, list[str]]], station_code: str,
                   entry: dict[int, list[str]]) -> None:
    """按数据库原顺序稳定合并同一场码的码位。"""
    station_code = str(station_code)
    for type_id in (2, 3, 12, 13):
        values = entry.get(type_id, [])
        if not values:
            continue
        output = target.setdefault(station_code, {}).setdefault(type_id, [])
        for value in values:
            if value and value not in output:
                output.append(value)


def parse_tdcs_code_map(raw: Any) -> dict[int, list[str]]:
    if isinstance(raw, str):
        raw = json.loads(raw)
    if not isinstance(raw, dict):
        return {}
    result: dict[int, list[str]] = {}
    for source_key, type_id in (("lightList", 3), ("switchList", 2), ("railwayList", 12)):
        names = []
        for value in raw.get(source_key, []):
            if isinstance(value, str):
                name = value.split(",", 1)[0].strip()
                if name and name not in names:
                    names.append(name)
        if names:
            result[type_id] = names
    return result


def load_code_maps_from_json(path: Path, station_codes: list[str]) -> dict[str, dict[int, list[str]]]:
    data = json.loads(path.read_text(encoding="utf-8-sig"))
    if len(station_codes) == 1 and any(str(k) in {"2", "3", "12", "13"} for k in data):
        return {station_codes[0]: normalize_code_map(data)}
    result = {}
    for station in station_codes:
        value = data.get(station)
        if isinstance(value, dict) and "code_map_data" in value:
            value = value["code_map_data"]
        if value is not None:
            result[station] = normalize_code_map(value)
    return result


def load_code_maps_from_pg(args: argparse.Namespace, station_codes: list[str]) -> dict[str, dict[int, list[str]]]:
    tdcs_table = getattr(args, "pg_tdcs_table", "t_tdcs_signal_code_map")
    if (not SAFE_IDENT.fullmatch(args.pg_schema) or not SAFE_IDENT.fullmatch(args.pg_table)
            or not SAFE_IDENT.fullmatch(tdcs_table)):
        raise ValueError("PostgreSQL schema/table 名称不合法")
    password = args.pg_password or os.environ.get("SIGNAL_PG_PASSWORD", "")
    if not password and sys.stdin.isatty():
        password = getpass.getpass("PostgreSQL password: ")
    if not password:
        raise ValueError("缺少数据库密码：请设置 SIGNAL_PG_PASSWORD 或传入 --pg-password")
    safe_codes = [c for c in station_codes if c.isdigit()]
    prefixes = {c[:7] for c in safe_codes if len(c) >= 7}
    if len(prefixes) == 1:
        station_condition = f"station_code LIKE '{next(iter(prefixes))}%'"
    else:
        quoted = ",".join("'" + c + "'" for c in safe_codes)
        station_condition = f"station_code IN ({quoted})"
    signal_sql = (
        f'SELECT station_code, station_name, code_map_data FROM "{args.pg_schema}"."{args.pg_table}" '
        f"WHERE input_type=1 AND code_map_data IS NOT NULL AND {station_condition} ORDER BY station_code"
    )
    tdcs_sql = (
        f'SELECT station_code, station_name, code_map_data, need_merge, merge_sta_code, top_sta_code '
        f'FROM "{args.pg_schema}"."{tdcs_table}" '
        f"WHERE code_map_data IS NOT NULL AND {station_condition} ORDER BY station_code"
    )
    pg = SimplePostgres(args.pg_host, args.pg_port, args.pg_db, args.pg_user, password, args.pg_timeout)
    try:
        signal_rows = pg.query(signal_sql)
        tdcs_rows = pg.query(tdcs_sql)
    finally:
        pg.close()
    result: dict[str, dict[int, list[str]]] = {}
    for row in signal_rows:
        station = str(row["station_code"])
        raw = json.loads(row["code_map_data"] or "{}")
        if isinstance(raw, dict) and isinstance(raw.get("child"), list):
            for child in raw["child"]:
                child_station = str(child.get("staCode", ""))
                if len(child_station) >= 11:
                    child_station = child_station[:9]
                if child_station:
                    merge_code_map(result, child_station, normalize_code_map(child.get("codeTable", {})))
        else:
            merge_code_map(result, station, normalize_code_map(raw))
    for row in tdcs_rows:
        station = str(row["station_code"])
        raw_tdcs_map = json.loads(row["code_map_data"] or "{}")
        try:
            need_merge = int(row.get("need_merge") or 0)
        except ValueError:
            need_merge = 0
        if need_merge == 1:
            station = str(row.get("merge_sta_code") or row.get("top_sta_code") or station)
        else:
            # Input-type 4 rows can use an administrative suffix such as "-by".
            # The TDCS cache log and map topology use the real nine-digit code,
            # which is also carried by srcSpecialDict.tcStaCode when configured.
            special = raw_tdcs_map.get("srcSpecialDict", {}) if isinstance(raw_tdcs_map, dict) else {}
            topology_station = str(special.get("tcStaCode") or "") if isinstance(special, dict) else ""
            if topology_station.isdigit() and len(topology_station) >= 9:
                station = topology_station[:9]
            else:
                code_match = re.match(r"(\d{9})", station)
                if code_match:
                    station = code_match.group(1)
        merge_code_map(result, station, parse_tdcs_code_map(raw_tdcs_map))
    return result


@dataclass
class Edge:
    edge_id: str
    a: str
    b: str
    track_name: str
    requirements: dict[str, int] = field(default_factory=dict)  # switch code -> 2/3
    requirement_text: list[str] = field(default_factory=list)
    ambiguous_requirement: bool = False


@dataclass
class Candidate:
    start_node: str
    end_node: str
    end_signals: list[str]
    end_signal_codes: list[str]
    end_flags: list[str]  # 终点性质:土挡/站界/空(信号终点)
    passed_signals: list[str]
    passed_signal_codes: list[str]
    track_names: list[str]
    track_codes: list[str]
    requirements: list[str]
    switch_requirements: dict[str, int]
    ambiguous: bool
    end_reason: str = ""


class StationTopology:
    def __init__(self, conn: sqlite3.Connection, station_code: str):
        self.station_code = station_code
        whole_station = len(station_code) == 7
        station_value = station_code + "%" if whole_station else station_code
        station_op = "LIKE" if whole_station else "="
        station = conn.execute(
            f"SELECT name FROM t_station WHERE code {station_op} ? ORDER BY code LIMIT 1", (station_value,)
        ).fetchone()
        self.station_name = station[0] if station else ""
        self.signals_by_name: dict[str, dict[str, Any]] = {}
        self.signal_name_by_code: dict[str, str] = {}
        self.signal_direction_by_code: dict[str, Optional[int]] = {}
        self.signal_posi_side_by_code: dict[str, int] = {}
        self.signal_function_type_by_name: dict[str, int] = {}
        self.signal_attach_by_name: dict[str, int] = {}
        for row in conn.execute(
            f"SELECT code,name,direction,COALESCE(posi_side,1),COALESCE(function_type,0),COALESCE(attach,0) "
            f"FROM t_signal_comm WHERE stcode {station_op} ? AND COALESCE(name,'')<>''",
            (station_value,),
        ):
            item = {"code": row[0], "name": row[1].strip(), "direction": row[2]}
            self.signals_by_name[item["name"]] = item
            self.signal_name_by_code[item["code"]] = item["name"]
            self.signal_direction_by_code[item["code"]] = item["direction"]
            self.signal_posi_side_by_code[item["code"]] = int(row[3] or 1)
            self.signal_function_type_by_name[item["name"]] = int(row[4] or 0)
            self.signal_attach_by_name[item["name"]] = int(row[5] or 0)
        self.switch_name_by_code = {
            row[0]: row[1].strip() for row in conn.execute(
                f"SELECT code,name FROM t_switch_comm WHERE stcode {station_op} ? AND COALESCE(name,'')<>''",
                (station_value,)
            )
        }
        self.switch_code_by_name = {v: k for k, v in self.switch_name_by_code.items()}
        self.nodes_by_signal_code: dict[str, list[str]] = defaultdict(list)
        self.signals_by_node: dict[str, list[str]] = defaultdict(list)
        self.signal_codes_by_node: dict[str, list[str]] = defaultdict(list)
        self.signal_role_by_node: dict[tuple[str, str], str] = {}
        for code, upsignal, downsignal in conn.execute(
            f"SELECT code,upsignal,downsignal FROM t_insulation_comm WHERE stcode {station_op} ?", (station_value,)
        ):
            for signal_code, role in ((upsignal, "up"), (downsignal, "down")):
                if signal_code:
                    self.nodes_by_signal_code[signal_code].append(code)
                    self.signal_role_by_node[(signal_code, code)] = role
                    if signal_code not in self.signal_codes_by_node[code]:
                        self.signal_codes_by_node[code].append(signal_code)
                    name = self.signal_name_by_code.get(signal_code)
                    if name and name not in self.signals_by_node[code]:
                        self.signals_by_node[code].append(name)
        self.edges: list[Edge] = []
        self.adj: dict[str, list[int]] = defaultdict(list)
        self.track_codes_by_name: dict[str, list[str]] = defaultdict(list)
        # 土挡:物理钢轨(code) -> 土挡 code;轨道电路边(edge_id) -> 土挡 code/name
        self.bumper_tracks: dict[str, str] = {}
        self.bumper_by_track_code: dict[str, str] = {}
        self.bumper_name_by_track_code: dict[str, str] = {}
        if whole_station:
            bumper_codes = {
                str(code) for code, in conn.execute(
                    "SELECT code FROM t_bumper_comm WHERE stcode LIKE ?", (station_value,)
                ) if code
            }
            if bumper_codes:
                bumper_track_rows = conn.execute(
                    "SELECT code,from_code,to_code FROM t_track_comm WHERE stcode LIKE ?", (station_value,)
                )
                for track_code, from_code, to_code in bumper_track_rows:
                    if str(from_code) in bumper_codes:
                        self.bumper_tracks[str(track_code)] = str(from_code)
                    elif str(to_code) in bumper_codes:
                        self.bumper_tracks[str(track_code)] = str(to_code)
        bumper_code_name = {
            str(code): str(name) for code, name in conn.execute("SELECT code,name FROM t_bumper_comm")
            if code
        }
        self.bumper_names_by_code = bumper_code_name
        physical_track_edges: dict[str, list[int]] = defaultdict(list)
        edge_where = (
            "stcode LIKE ? OR substr(from_code,1,7)=? OR substr(to_code,1,7)=?"
            if whole_station else "stcode=?"
        )
        edge_params = ((station_value, station_code[:7], station_code[:7]) if whole_station else (station_value,))
        for row in conn.execute(
            "SELECT code,from_code,to_code,name,switches,positions,tracks FROM t_track_circuit_comm WHERE " + edge_where,
            edge_params,
        ):
            edge_id, a, b, name, switches, positions, tracks = row
            switch_codes, pos = split_csv(switches), split_csv(positions)
            requirements: dict[str, int] = {}
            req_text: list[str] = []
            ambiguous = False
            if switch_codes:
                if len(pos) != 2 * len(switch_codes):
                    ambiguous = True
                else:
                    for i, switch_code in enumerate(switch_codes):
                        pair = {pos[2 * i], pos[2 * i + 1]}
                        state = 2 if pair == {"1", "2"} else 3 if pair == {"1", "3"} else None
                        switch_name = self.switch_name_by_code.get(switch_code, switch_code)
                        if state is None:
                            ambiguous = True
                            req_text.append(f"{switch_name}=未知({pos[2*i]},{pos[2*i+1]})")
                        else:
                            requirements[switch_code] = state
                            req_text.append(f"{switch_name}={SWITCH_LABEL[state]}")
            edge = Edge(str(edge_id), str(a), str(b), (name or str(edge_id)).strip(), requirements, req_text, ambiguous)
            self.track_codes_by_name[edge.track_name].append(edge.edge_id)
            index = len(self.edges)
            self.edges.append(edge)
            self.adj[edge.a].append(index)
            self.adj[edge.b].append(index)
            for track_code in split_csv(tracks):
                physical_track_edges[track_code].append(index)
                bumper_code = self.bumper_tracks.get(track_code)
                if bumper_code:
                    self.bumper_by_track_code[edge.edge_id] = bumper_code
                    self.bumper_name_by_track_code[edge.edge_id] = self.bumper_names_by_code.get(
                        bumper_code, bumper_code
                    )

        if whole_station:
            physical_connections = {
                str(code): (str(from_code or ""), str(to_code or ""))
                for code, from_code, to_code in conn.execute(
                    "SELECT code,from_code,to_code FROM t_track_comm WHERE stcode LIKE ?",
                    (station_value,),
                )
            }
            linked_boundaries: set[tuple[str, str]] = set()
            for track_code, edge_indexes in physical_track_edges.items():
                if len(edge_indexes) < 2 or track_code not in physical_connections:
                    continue
                signal_codes = set(physical_connections[track_code]) - {""}
                boundaries: list[tuple[str, int]] = []
                for edge_index in edge_indexes:
                    edge = self.edges[edge_index]
                    signal_nodes = {
                        node for code in signal_codes
                        for node in self.nodes_by_signal_code.get(code, [])
                    }
                    if edge.a in signal_nodes and edge.b not in signal_nodes:
                        boundaries.append((edge.b, edge_index))
                    elif edge.b in signal_nodes and edge.a not in signal_nodes:
                        boundaries.append((edge.a, edge_index))
                for left_index, (left_node, left_edge_index) in enumerate(boundaries):
                    for right_node, right_edge_index in boundaries[left_index + 1:]:
                        if self.edges[left_edge_index].edge_id[:9] == self.edges[right_edge_index].edge_id[:9]:
                            continue
                        pair = tuple(sorted((left_node, right_node)))
                        if left_node == right_node or pair in linked_boundaries:
                            continue
                        linked_boundaries.add(pair)
                        connector = Edge(f"LINK:{track_code}", left_node, right_node, "")
                        connector_index = len(self.edges)
                        self.edges.append(connector)
                        self.adj[left_node].append(connector_index)
                        self.adj[right_node].append(connector_index)

    def approach_tracks(self, signal_code: str,
                        switch_states_by_code: dict[str, int] | None = None) -> tuple[list[str], list[str]]:
        """Return the tracks on the rear/approach side of a signal."""
        switch_states_by_code = switch_states_by_code or {}
        codes: list[str] = []
        names: list[str] = []
        for node in self.nodes_by_signal_code.get(signal_code, []):
            role = self.signal_role_by_node.get((signal_code, node))
            if not role:
                continue
            # Route-forward: up leaves from_code, down leaves to_code.  The
            # approach side is the opposite edge orientation at the signal node.
            route_uses_from = role == "up"
            for edge_index in self.adj.get(node, []):
                edge = self.edges[edge_index]
                is_route_forward = (
                    (route_uses_from and edge.a == node)
                    or (not route_uses_from and edge.b == node)
                )
                if is_route_forward or edge.edge_id in codes:
                    continue
                if any(
                    switch_states_by_code.get(code) != required_state
                    for code, required_state in edge.requirements.items()
                    if code in switch_states_by_code
                ):
                    continue
                codes.append(edge.edge_id)
                names.append(edge.track_name)
        return names, codes

    def candidates(self, signal_code: str, switch_states_by_code: dict[str, int],
                   max_depth: int, max_candidates: int,
                   pass_signal_codes: set[str] | None = None,
                   signal_states_by_code: dict[str, int] | None = None,
                   is_shunting_route: bool | None = None) -> list[Candidate]:
        if signal_code not in self.signal_name_by_code:
            return []
        signal_name = self.signal_name_by_code[signal_code]
        signal_direction = self.signal_direction_by_code.get(signal_code)
        start_is_shunting = (
            self.signal_function_type_by_name.get(signal_name) == 5
            if is_shunting_route is None else is_shunting_route
        )
        starts = self.nodes_by_signal_code.get(signal_code, [])
        pass_signal_codes = pass_signal_codes or set()
        continuation_signal_codes = set(pass_signal_codes)
        signal_states_by_code = signal_states_by_code or {}
        open_signal_codes = pass_signal_codes | {
            code for code, state in signal_states_by_code.items() if state == 3
        }
        open_signal_codes.discard(signal_code)

        def edge_station_code(edge: Edge) -> str:
            """Return the 9-digit yard code carried by a real track edge."""
            return edge.edge_id[:9] if edge.edge_id[:9].isdigit() else ""

        def last_path_station(path: list[int]) -> str:
            for edge_index in reversed(path):
                station = edge_station_code(self.edges[edge_index])
                if station:
                    return station
            return signal_code[:9]

        def station_has_open_signal(station: str) -> bool:
            return any(code.startswith(station) for code in open_signal_codes)

        def is_shunting_signal(code: str) -> bool:
            name = self.signal_name_by_code.get(code, "")
            return self.signal_function_type_by_name.get(name) == 5

        def is_entry_signal(code: str) -> bool:
            name = self.signal_name_by_code.get(code, "")
            return self.signal_function_type_by_name.get(name) == 1

        def is_valid_endpoint(code: str, node: str, path: list[int], start: str) -> bool:
            if code == signal_code or not path:
                return False
            if code in open_signal_codes:
                return False
            incoming_edge = self.edges[path[-1]]
            role = self.signal_role_by_node.get((code, node))
            faces_arriving_route = (
                (role == "up" and incoming_edge.b == node)
                or (role == "down" and incoming_edge.a == node)
            )
            if not faces_arriving_route:
                return False
            if start_is_shunting:
                # A shunting route ends only at a signal facing the movement.
                # Opposing signals are passed from the rear and must not reverse
                # the route or terminate it prematurely.
                current = start
                traversed_signal_codes: set[str] = set()
                for edge_index in path:
                    edge = self.edges[edge_index]
                    current = edge.b if edge.a == current else edge.a
                    traversed_signal_codes.update(self.signal_codes_by_node.get(current, []))
                # 需保证本批连续开放的信号在拓扑上确实被该调车路径经过。但
                # active_continuations 用时间窗(<5秒且同时保持开放)筛出"同批"信号,
                # 可能把站内同时开放却拓扑无关的信号(如另一条进路的信号)也算进来。
                # 因此这里改为只校验"路径确实经过的开放信号必须属于本批",而非要求
                # 本批信号必须全部被路径经过——否则无关的同时开放信号会错误地阻止
                # 真正的终点信号被采纳。
                traversed_open = traversed_signal_codes & open_signal_codes
                if not traversed_open.issubset(continuation_signal_codes):
                    return False
                return not any(
                    node_code in open_signal_codes
                    for node_code in self.signal_codes_by_node.get(node, [])
                )
            if is_shunting_signal(code) or is_entry_signal(code):
                return False
            state = signal_states_by_code.get(code)
            return state is None or state == 4

        def active(edge: Edge) -> bool:
            # 已知状态必须匹配。
            return all(code not in switch_states_by_code or switch_states_by_code[code] == value
                       for code, value in edge.requirements.items())

        def merged_requirements(edges: list[Edge]) -> tuple[dict[str, int], bool]:
            merged: dict[str, int] = {}
            for edge in edges:
                for code, value in edge.requirements.items():
                    if code in merged and merged[code] != value:
                        return merged, True
                    merged[code] = value
            return merged, False

        def unresolved_end_reason(node: str, path: list[int]) -> str:
            """Explain why a traversed path cannot expose a displayable endpoint."""
            reasons: list[str] = []
            incoming_edge = self.edges[path[-1]] if path else None
            for code in self.signal_codes_by_node.get(node, []):
                if code == signal_code or incoming_edge is None:
                    continue
                role = self.signal_role_by_node.get((code, node))
                faces_arriving = (
                    (role == "up" and incoming_edge.b == node)
                    or (role == "down" and incoming_edge.a == node)
                )
                if not faces_arriving:
                    continue
                name = self.signal_name_by_code.get(code, code)
                if code in open_signal_codes:
                    reasons.append(f"迎向信号{name}仍处于开放状态")
                elif not start_is_shunting and is_shunting_signal(code):
                    reasons.append(
                        f"迎向信号{name}为调车信号，当前列车进路规则不将其作为终点"
                    )
                elif not start_is_shunting and is_entry_signal(code):
                    reasons.append(
                        f"迎向信号{name}为进站信号，当前列车进路按站界处理"
                    )
                elif signal_states_by_code.get(code) not in (None, 4):
                    reasons.append(f"迎向信号{name}未处于关闭状态")

            blocked_switches: list[str] = []
            for edge_index in self.adj.get(node, []):
                if edge_index in path:
                    continue
                edge = self.edges[edge_index]
                mismatches = []
                for switch_code, required_state in edge.requirements.items():
                    actual_state = switch_states_by_code.get(switch_code)
                    if actual_state is None or actual_state == required_state:
                        continue
                    switch_name = self.switch_name_by_code.get(switch_code, switch_code)
                    mismatches.append(
                        f"{switch_name}需{SWITCH_LABEL.get(required_state, required_state)}、"
                        f"实际{SWITCH_LABEL.get(actual_state, actual_state)}"
                    )
                if mismatches:
                    blocked_switches.append(
                        f"后续区段{edge.track_name or edge.edge_id}被" + "、".join(mismatches) + "阻断"
                    )
            reasons.extend(blocked_switches)
            if reasons:
                return "；".join(dict.fromkeys(reasons))
            last_track = self.edges[path[-1]].track_name if path else ""
            return f"路径在{last_track or node}末端无可用终点信号、土挡或可继续区段"

        result: list[Candidate] = []
        seen_signatures: set[tuple[Any, ...]] = set()
        for start in starts:
            def passed_signals(edges: list[Edge]) -> tuple[list[str], list[str]]:
                current = start
                codes: list[str] = []
                for edge in edges:
                    current = edge.b if edge.a == current else edge.a
                    for code in self.signal_codes_by_node.get(current, []):
                        if code in open_signal_codes and code not in codes:
                            codes.append(code)
                return [self.signal_name_by_code.get(code, code) for code in codes], codes

            queue = deque([(start, [], {start}, {})])
            expansion_count = 0
            expansion_limit = max(1000, max_candidates * 10)
            while queue and len(result) < max_candidates and expansion_count < expansion_limit:
                # Finish a bounded path before exploring its siblings. Breadth-first
                # enumeration can exhaust the budget on shallow converging branches
                # before any path reaches a terminal signal.
                node, path, visited_nodes, path_requirements = queue.pop()
                expansion_count += 1
                endpoint_codes = [
                    code for code in self.signal_codes_by_node.get(node, [])
                    if is_valid_endpoint(code, node, path, start)
                ]
                endpoint_signals = [self.signal_name_by_code.get(code, code) for code in endpoint_codes]
                endpoint_flags = [
                    "站界" if is_entry_signal(code) else ""
                    for code in endpoint_codes
                ]
                if path and endpoint_codes:
                    edges = [self.edges[i] for i in path]
                    switch_requirements, conflicting_requirements = merged_requirements(edges)
                    if conflicting_requirements:
                        continue
                    signature = (start, node, tuple(e.edge_id for e in edges))
                    if signature not in seen_signatures:
                        seen_signatures.add(signature)
                        passed_names, passed_codes = passed_signals(edges)
                        result.append(Candidate(
                            start, node, endpoint_signals, endpoint_codes, endpoint_flags,
                            passed_names, passed_codes,
                            [e.track_name for e in edges if e.track_name],
                            [e.edge_id for e in edges if e.track_name],
                            list(dict.fromkeys(x for e in edges for x in e.requirement_text)),
                            switch_requirements,
                            any(e.ambiguous_requirement for e in edges)
                            or any(code not in switch_states_by_code for e in edges for code in e.requirements),
                        ))
                    continue
                if path and any(
                    code != signal_code and is_entry_signal(code)
                    for code in self.signal_codes_by_node.get(node, [])
                ):
                    edges = [self.edges[i] for i in path]
                    switch_requirements, conflicting_requirements = merged_requirements(edges)
                    if conflicting_requirements:
                        continue
                    signature = (start, node, tuple(e.edge_id for e in edges))
                    if signature not in seen_signatures:
                        seen_signatures.add(signature)
                        passed_names, passed_codes = passed_signals(edges)
                        result.append(Candidate(
                            start, node, [], [], [],
                            passed_names, passed_codes,
                            [e.track_name for e in edges if e.track_name],
                            [e.edge_id for e in edges if e.track_name],
                            list(dict.fromkeys(x for e in edges for x in e.requirement_text)),
                            switch_requirements,
                            any(e.ambiguous_requirement for e in edges)
                            or any(code not in switch_states_by_code for e in edges for code in e.requirements),
                            "到达进站信号边界，当前规则不把该信号列为进路终点",
                        ))
                    continue
                if len(path) >= max_depth:
                    continue
                forward_signal_codes = (
                    [signal_code] if not path else [
                        code for code in self.signal_codes_by_node.get(node, [])
                        if code in open_signal_codes
                        and self.signal_direction_by_code.get(code) == signal_direction
                    ]
                )

                def faces_forward(edge: Edge) -> bool:
                    orientations = []
                    for code in forward_signal_codes:
                        role = self.signal_role_by_node.get((code, node))
                        if not role:
                            continue
                        # Traffic flow follows the graph's directed from/to topology:
                        # an upsignal leaves from_code and a downsignal leaves to_code.
                        # posi_side/angle describe how the symbol is drawn and must not
                        # reverse the route.
                        use_from = role == "up"
                        orientations.append(use_from)
                    if not orientations:
                        return True
                    return any(
                        (use_from and edge.a == node)
                        or (not use_from and edge.b == node)
                        for use_from in orientations
                    )

                next_edges = []
                for edge_index in self.adj.get(node, []):
                    if edge_index in path:
                        continue
                    edge = self.edges[edge_index]
                    other = edge.b if edge.a == node else edge.a
                    if other in visited_nodes or not active(edge) or not faces_forward(edge):
                        continue
                    next_station = edge_station_code(edge)
                    current_station = last_path_station(path)
                    # A route may leave its origin yard, but it must not traverse a
                    # signal-less intermediate yard into yet another yard.  Without
                    # an open signal in that intermediate yard, topology alone is
                    # not sufficient evidence for a cross-yard continuation.
                    if (
                        path
                        and current_station != signal_code[:9]
                        and next_station
                        and next_station != current_station
                        and not station_has_open_signal(current_station)
                    ):
                        continue
                    next_edges.append((edge_index, other))
                if not next_edges and path:
                    edges = [self.edges[i] for i in path]
                    switch_requirements, conflicting_requirements = merged_requirements(edges)
                    if conflicting_requirements:
                        continue
                    signature = (start, node, tuple(e.edge_id for e in edges))
                    if signature not in seen_signatures:
                        seen_signatures.add(signature)
                        passed_names, passed_codes = passed_signals(edges)
                        bumper_code, bumper_name = "", ""
                        for edge in reversed(edges):
                            bc = self.bumper_by_track_code.get(edge.edge_id)
                            if bc:
                                bumper_code, bumper_name = bc, self.bumper_name_by_track_code.get(
                                    edge.edge_id, bc
                                )
                                break
                        if bumper_code:
                            end_codes, end_names, end_flags, end_reason = (
                                [bumper_code], [bumper_name], ["土挡"], ""
                            )
                        else:
                            end_codes, end_names, end_flags = [], [], []
                            end_reason = unresolved_end_reason(node, path)
                        result.append(Candidate(
                            start, node, end_names, end_codes, end_flags,
                            passed_names, passed_codes,
                            [e.track_name for e in edges if e.track_name],
                            [e.edge_id for e in edges if e.track_name],
                            list(dict.fromkeys(x for e in edges for x in e.requirement_text)),
                            switch_requirements,
                            any(e.ambiguous_requirement for e in edges)
                            or any(code not in switch_states_by_code for e in edges for code in e.requirements),
                            end_reason,
                        ))
                for edge_index, other in reversed(next_edges):
                    edge = self.edges[edge_index]
                    next_requirements = dict(path_requirements)
                    conflict = False
                    for code, value in edge.requirements.items():
                        if code in next_requirements and next_requirements[code] != value:
                            conflict = True
                            break
                        next_requirements[code] = value
                    if conflict:
                        continue
                    next_path = path + [edge_index]
                    # Distinct paths may converge with identical switch requirements.
                    # Preserve their evidence paths; visited_nodes prevents cycles and
                    # the existing depth/candidate/expansion limits bound the search.
                    queue.append((other, next_path, visited_nodes | {other}, next_requirements))
        return result


def open_map(path: Path) -> sqlite3.Connection:
    conn = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    return conn


def parse_frame(hex_text: str) -> tuple[list[int], list[int], list[int]]:
    try:
        data = bytes.fromhex(hex_text)
    except ValueError as exc:
        raise ValueError(f"十六进制数据非法: {exc}") from exc
    if len(data) < 12 or data[:4] != b"\xfd\xfd\xfd\x7d" or data[-1:] != b"\x7e":
        raise ValueError("帧头/帧尾不正确")
    pos, sections = 4, {}
    for expected in (0xAA, 0xBB, 0xCC):
        if pos + 2 > len(data) or data[pos] != expected:
            raise ValueError(f"缺少 {expected:02X} 段")
        length = data[pos + 1]
        pos += 2
        if pos + length > len(data):
            raise ValueError(f"{expected:02X} 段长度越界")
        sections[expected] = list(data[pos:pos + length])
        pos += length
    # 尾部为 2 字节校验值 + 7E；算法由设备协议定义，这里只做结构校验。
    if len(data) - pos != 3:
        raise ValueError(f"尾部长度异常: {len(data) - pos}")
    return sections[0xAA], sections[0xBB], sections[0xCC]


def lcs_match_indices(left: list[str], right: list[str]) -> list[int]:
    if not left or not right:
        return []
    dp = [[0] * (len(right) + 1) for _ in range(len(left) + 1)]
    for i, a in enumerate(left, 1):
        for j, b in enumerate(right, 1):
            dp[i][j] = dp[i - 1][j - 1] + 1 if a == b else max(dp[i - 1][j], dp[i][j - 1])
    indexes: list[int] = []
    i, j = len(left), len(right)
    while i and j:
        if left[i - 1] == right[j - 1]:
            indexes.append(j - 1)
            i -= 1
            j -= 1
        elif dp[i - 1][j] >= dp[i][j - 1]:
            i -= 1
        else:
            j -= 1
    indexes.reverse()
    return indexes


def match_candidate(
    candidate: Candidate, occupied: list[tuple[str, str]],
    timestamps: list[datetime] | None = None,
) -> tuple[int, list[tuple[str, str]], str]:
    """Match chronology while treating events from one snapshot as unordered."""
    if timestamps is not None and len(timestamps) != len(occupied):
        raise ValueError("占用时刻数量与占用记录数量不一致")
    path = list(dict.fromkeys(
        f"{code[:9]}|{name}" for code, name in zip(candidate.track_codes, candidate.track_names)
    ))
    path_set = set(path)
    relevant_indexes = [index for index, (station, name) in enumerate(occupied)
                        if f"{station}|{name}" in path_set]

    def match(ordered_path: list[str]) -> list[tuple[str, str]]:
        indexes = relevant_indexes
        if timestamps is not None:
            ranks = {key: rank for rank, key in enumerate(ordered_path)}
            indexes = sorted(indexes, key=lambda index: (
                timestamps[index], ranks[f"{occupied[index][0]}|{occupied[index][1]}"]
            ))
        relevant = [occupied[index] for index in indexes]
        keys = [f"{station}|{name}" for station, name in relevant]
        return [relevant[index] for index in lcs_match_indices(ordered_path, keys)]

    forward = match(path)
    reverse = match(list(reversed(path)))
    if len(forward) >= len(reverse):
        return len(forward), forward, "正向"
    return len(reverse), reverse, "反向"


def state_bound_candidate_occupancy(
    path_keys: list[tuple[str, str]],
    opened: datetime,
    track_state_changes: dict[tuple[str, str], list[tuple[datetime, int]]],
) -> tuple[bool, list[tuple[datetime, str, str]], datetime | None, datetime | None]:
    """Return occupancy evidence from the lock cycle containing signal opening."""
    unique_keys = list(dict.fromkeys(path_keys))
    observed_keys = 0
    active_keys = 0
    cycle_starts: list[datetime] = []
    cycle_ends: list[datetime] = []
    occurrences: list[tuple[datetime, str, str]] = []

    for key in unique_keys:
        changes = track_state_changes.get(key, [])
        if not changes:
            continue
        observed_keys += 1
        state_index = next(
            (index for index in range(len(changes) - 1, -1, -1) if changes[index][0] <= opened),
            None,
        )
        if state_index is None or changes[state_index][1] not in (1, 2):
            continue
        active_keys += 1

        cycle_start_index = state_index
        while cycle_start_index > 0 and changes[cycle_start_index - 1][1] != 0:
            cycle_start_index -= 1
        # changes[0] is the device snapshot at the beginning of the log, not an
        # observed transition.  An already active initial state proves that the
        # lock cycle exists, but cannot prove when it began.
        if cycle_start_index > 0:
            cycle_starts.append(changes[cycle_start_index][0])

        cycle_end_index = next(
            (
                index for index in range(state_index + 1, len(changes))
                if changes[index][0] > opened and changes[index][1] == 0
            ),
            None,
        )
        if cycle_end_index is not None:
            cycle_ends.append(changes[cycle_end_index][0])

        if changes[state_index][1] == 1:
            occupied_index = next(
                (
                    index for index in range(state_index, cycle_start_index - 1, -1)
                    if changes[index][1] == 1
                ),
                state_index,
            )
            # A first-record value of 1 means "occupied when observation began".
            # It must not be treated as a train entering this section.
            if occupied_index > 0:
                occurrences.append((changes[occupied_index][0], key[0], key[1]))
        occurrence_end = cycle_end_index if cycle_end_index is not None else len(changes)
        occurrences.extend(
            (time, key[0], key[1])
            for time, state in changes[state_index + 1:occurrence_end]
            if state == 1
        )

    state_backed = observed_keys > 0 and active_keys == observed_keys
    if not state_backed:
        return False, [], None, None
    state_end = max(cycle_ends) if len(cycle_ends) == active_keys else None
    state_start = min(cycle_starts) if len(cycle_starts) == active_keys else None
    return True, sorted(set(occurrences)), state_start, state_end


def is_track_occupancy_transition(event: dict[str, Any]) -> bool:
    """Return true only for an observed transition into occupied state.

    The first exported state has an empty ``old_value`` and is only a snapshot of
    the already-existing condition at the start of observation.
    """
    return str(event.get("new_value", "")).strip() == "1" and str(
        event.get("old_value", "")
    ).strip() != ""


def route_has_evidence_at_or_before(row: dict[str, Any], cutoff: datetime) -> bool:
    return any(
        parse_time(value) <= cutoff
        for value in str(row.get("evidence_times", "") or "").split(",")
        if value
    )


def later_route_can_take_over(
    row: dict[str, Any], later_start: datetime, same_start_signal: bool = True
) -> bool:
    """Decide whether a later route may replace the current route display interval.

    A repeated attempt from the same start signal may replace an attempt which has
    not started moving. A different shunting start signal must not truncate a
    candidate that has no occupancy evidence: topology overlap alone does not show
    that the earlier route was physically established and subsequently released.
    """
    has_evidence = route_has_evidence_at_or_before(row, later_start)
    if not has_evidence and not same_start_signal:
        return False
    return not has_evidence


def route_signal_intervals_overlap(
    left: dict[str, Any], right: dict[str, Any]
) -> bool:
    """Return whether two basic routes have overlapping signal-open lifecycles."""
    left_start = parse_time(left.get("route_full_open_time") or left["open_time"])
    right_start = parse_time(right.get("route_full_open_time") or right["open_time"])
    left_end_text = (
        left.get("_open_signal_close_time")
        if "_open_signal_close_time" in left else left.get("close_time")
    )
    right_end_text = (
        right.get("_open_signal_close_time")
        if "_open_signal_close_time" in right else right.get("close_time")
    )
    left_end = parse_time(left_end_text) if left_end_text else None
    right_end = parse_time(right_end_text) if right_end_text else None
    return (
        (left_end is None or right_start < left_end)
        and (right_end is None or left_start < right_end)
    )


def route_evidence_order_is_causal(
    upstream: dict[str, Any], downstream: dict[str, Any]
) -> bool:
    """Reject a downstream movement completed before the upstream one began."""
    upstream_times = [
        parse_time(value)
        for value in str(upstream.get("evidence_times", "") or "").split(",")
        if value
    ]
    downstream_times = [
        parse_time(value)
        for value in str(downstream.get("evidence_times", "") or "").split(",")
        if value
    ]
    if not upstream_times:
        return not downstream_times
    if not downstream_times:
        return True
    return max(downstream_times) >= min(upstream_times)


def shunting_route_end_time(
    terminal_evidence: tuple[datetime, str, str] | None,
    preceding_evidence: list[tuple[datetime, str, str]],
    track_normal_times: dict[tuple[str, str], list[datetime]],
) -> datetime | None:
    if terminal_evidence is None:
        return None
    completed_times = [terminal_evidence[0]]
    for occupied_time, station_code, track_name in preceding_evidence:
        normal_time = next(
            (
                value for value in track_normal_times.get((station_code, track_name), [])
                if value > occupied_time
            ),
            None,
        )
        if normal_time is None:
            return None
        completed_times.append(normal_time)
    return max(completed_times)


RAW_ANOMALY_LABELS = {
    "malformed": "报文格式错误",
    "invalid": "非法报文",
    "receiverVariant": "接收端扩展副本",
    "padding": "全量包额外填充",
    "gap": "完整性编号断档",
    "fullMismatch": "全量/增量状态不一致",
    "outOfRange": "变化码位越界",
}

RAW_DISCARD_LABELS = {
    "exactDuplicate": "精确重复报文",
    "receiverVariant": "接收端扩展副本",
    "malformed": "格式错误报文",
    "invalid": "非法报文",
}


def raw_anomaly_rows(raw: dict[str, Any]) -> list[dict[str, Any]]:
    """Convert decoder findings into rows consumed by the GUI anomaly table."""
    frame_time_by_line = {
        frame.get("logLine"): frame.get("logTime", "")
        for frame in raw.get("frames", [])
    }
    rows: list[dict[str, Any]] = []
    for index, issue in enumerate(raw.get("issues", []), 1):
        issue_type = str(issue.get("type", ""))
        time_text = str(
            issue.get("logTime") or frame_time_by_line.get(issue.get("line"), "")
        )
        points = issue.get("points")
        point = issue.get("point")
        if points:
            object_name = "码位 " + ",".join(str(value) for value in points)
        elif point is not None:
            object_name = f"码位 {point}"
        elif issue.get("sequence") is not None:
            object_name = f"完整性编号 {issue['sequence']}"
        else:
            object_name = "原始报文"
        source = ""
        if issue.get("file"):
            source = f"（{Path(issue['file']).name} 第{issue.get('sourceLine', '?')}行）"
        endpoint = ""
        if issue.get("sourceIp"):
            endpoint = f" {issue['sourceIp']}:{issue.get('sourcePort', '')}"
        rows.append({
            "time": time_text,
            "station_code": raw.get("station", {}).get("code", ""),
            "category": RAW_ANOMALY_LABELS.get(issue_type, issue_type or "未知异常"),
            "object_name": object_name,
            "source_ip": issue.get("sourceIp", ""),
            "source_port": issue.get("sourcePort", ""),
            "detail": (
                f"{issue.get('message', '')}{endpoint}{source} "
                f"[异常序号 {index}]"
            ),
        })
    devices = raw.get("devices", [])
    for frame in raw.get("frames", []):
        groups = {}
        for device, state in zip(devices, frame.get("states", [])):
            if state.get("quality") != "known":
                groups.setdefault(state.get("reason", "missingBits"), []).append(device.get("name", ""))
            if state.get("conflict"):
                groups.setdefault("conflict", []).append(device.get("name", ""))
        descriptions = {
            "missingBits": ("状态数据不完整", "缺少完整全量基线或码位，地图按未知状态显示"),
            "noActiveAspect": ("信号灯位未置位", "灯位码位已读取，但已配置灯位均为0，无法确定灯色，地图按未知状态显示"),
            "noAspectMapping": ("信号灯位未配置", "未配置受支持的灯位映射，地图按未知状态显示"),
            "conflict": ("设备状态冲突", "存在多个不同状态同时置位，当前按配置优先级显示，需核对映射及原始报文"),
        }
        for reason, names in groups.items():
            category, detail = descriptions.get(reason, descriptions["missingBits"])
            conflict_details = []
            if reason == "conflict":
                for device, state in zip(devices, frame.get("states", [])):
                    if not state.get("conflict"):
                        continue
                    refs = [
                        f"{ref['name']}（{'逻辑索引' if ref.get('isLogic') else '码位'} {ref['point']}，"
                        f"有效值={ref['value']}，{ref.get('label') or '状态' + str(ref.get('code'))}）"
                        for ref in state.get("activeRefs", [])
                    ]
                    if refs:
                        conflict_details.append(f"{device.get('name', '')}：" + "、".join(refs)
                                                + f"；当前显示 {state.get('label', '')}")
            rows.append({
                "time": frame.get("logTime", ""),
                "station_code": raw.get("station", {}).get("code", ""),
                "category": category, "object_name": "、".join(names),
                "source_ip": frame.get("sourceIp", ""), "source_port": frame.get("sourcePort", ""),
                "detail": f"本帧有 {len(names)} 个设备{detail}"
                          + ("；" + "；".join(conflict_details) if conflict_details else ""),
            })
    return sorted(rows, key=lambda row: (str(row["time"]), str(row["detail"])))

def raw_discarded_message_rows(raw: dict[str, Any]) -> list[dict[str, Any]]:
    """Retain the exact hexadecimal payloads that were not used by replay."""
    rows: list[dict[str, Any]] = []
    for item in raw.get("discarded", []):
        source = item.get("file", "")
        source_line = item.get("sourceLine", "")
        kept_file = item.get("keptFile", "")
        kept_line = item.get("keptSourceLine", "")
        kept_source = (
            f"{Path(kept_file).name}:{kept_line}"
            if kept_file and kept_line not in ("", None)
            else ""
        )
        kept_ip = item.get("keptIp", "")
        if kept_ip:
            kept_source += f" ({kept_ip}:{item.get('keptPort', '')})"
        rows.append({
            "time": item.get("logTime", ""),
            "station_code": raw.get("station", {}).get("code", ""),
            "category": RAW_DISCARD_LABELS.get(
                str(item.get("type", "")), str(item.get("type", ""))
            ),
            "source_file": str(source),
            "source_line": source_line,
            "source_ip": item.get("sourceIp", ""),
            "source_port": item.get("sourcePort", ""),
            "sequence": item.get("sequence", ""),
            "whole_pack_hex": item.get("wholeHex", ""),
            "kept_source": kept_source,
            "kept_whole_pack_hex": item.get("keptWholeHex", ""),
            "reason": item.get("reason", ""),
        })
    return sorted(
        rows,
        key=lambda row: (
            str(row["time"]),
            str(row["source_file"]),
            int(row["source_line"] or 0),
        ),
    )


def _digit_switch_occupancy(related: list[dict[str, Any]], states: dict[int, int]) -> int:
    values = {}
    for suffix in ("QH", "QB"):
        bits = [states.get(int(row["digit_bit_position"])) for row in related
                if row["relation_suffix"] == suffix and not row.get("qualifier")]
        if not bits or any(bit is None for bit in bits) or len(set(bits)) != 1:
            return -1
        values[suffix] = bits[0]
    return {(0, 0): 0, (1, 0): 1, (0, 1): 2, (1, 1): 1}.get(
        (values["QH"], values["QB"]), -1)


def _digit_replay_value(
    map_type: str, related: list[dict[str, Any]], states: dict[int, int]
) -> int:
    active = {
        row["relation_suffix"]
        for row in related
        if row.get("qualifier") == ""
        and states.get(int(row["digit_bit_position"])) == 1
    }
    if map_type == "signal":
        from raw_signal_decode import digit_signal_aspect_code
        metadata = related[0] if related else {}
        codes = {digit_signal_aspect_code(suffix, metadata.get("map_function_type", 0),
                                         metadata.get("map_attach", 0)) for suffix in active}
        codes.discard(None)
        return next(iter(codes)) if len(codes) == 1 else -1
    if map_type == "switch":
        positions = active.intersection({"L", "U"})
        if positions == {"L"}:
            return 2
        if positions == {"U"}:
            return 3
        position_refs = [row for row in related if row["relation_suffix"] in {"L", "U"}
                         and not row.get("qualifier")]
        if ({row["relation_suffix"] for row in position_refs} == {"L", "U"}
                and all(states.get(int(row["digit_bit_position"])) == 0 for row in position_refs)):
            return 4  # Complete position data: neither indication is active.
        return -1
    if map_type == "track":
        if any(row["relation_suffix"] in {"QH", "QB"} and not row.get("qualifier")
               for row in related):
            return _digit_switch_occupancy(related, states)
        aspects = {}
        for suffix in ("H", "B"):
            values = [states.get(int(row["digit_bit_position"])) for row in related
                      if row["relation_suffix"] == suffix and not row.get("qualifier")]
            if not values or any(value is None for value in values):
                return -1
            aspects[suffix] = any(values)
        # Match configured JSON track decoding: occupied overrides a white
        # indication, while two known zero indications mean a normal section.
        return 1 if aspects["H"] else 2 if aspects["B"] else 0
    return -1


def export_raw_replay_events(output_dir, frames, devices):
    """Export initial states and observed transitions from replayed snapshots."""
    fields = ["time", "station_code", "station_name", "source_kind", "object_name",
              "object_code", "index", "old_value", "new_value", "old_state", "new_state"]
    aspect_states = {**RAW_SIGNAL_NORMALIZED_STATE, 5: 3, 6: 3, 7: 3, 8: 4, 9: 3,
                     10: 3, 11: 3, 12: 3, 13: 3, 14: 4}
    previous = {}
    events = {kind: [] for kind in ("signal", "switch", "track")}
    columns = {"signal": "signal_value_map", "switch": "switch_value_map", "track": "rail_value_map"}
    labels = {"signal": SIGNAL_LABEL, "switch": SWITCH_LABEL, "track": TRACK_LABEL}
    for frame in frames:
        maps = {kind: json.loads(frame.get(column) or "{}") for kind, column in columns.items()}
        for index, device in enumerate(devices):
            kind, name, code = device["map_type"], device["map_name"], device["map_code"]
            if name not in maps[kind]:
                continue
            raw_value = maps[kind][name]
            key = (frame["station_code"], kind, code, name)
            prior = previous.get(key)
            previous[key] = raw_value
            if prior == raw_value:
                continue
            value = aspect_states.get(raw_value, 0) if kind == "signal" else raw_value
            old = aspect_states.get(prior, 0) if kind == "signal" and prior is not None else prior
            event = {key: frame.get(key, "") for key in ("time", "station_code", "station_name", "source_kind")}
            event.update(object_name=name, object_code=code, index=index,
                         old_value="" if old is None else old, new_value=value,
                         old_state="初始" if old is None else labels[kind].get(old, "未知"),
                         new_state=labels[kind].get(value, "未知"))
            if kind == "signal":
                event.update(raw_old_value="" if prior is None else prior, raw_new_value=raw_value)
            events[kind].append(event)
    for kind, rows in events.items():
        columns_out = fields[:-4] + ["raw_old_value", "raw_new_value"] + fields[-4:] if kind == "signal" else fields
        write_csv(output_dir / f"{kind}_events.csv", rows, columns_out)
    write_csv(output_dir / "frame_times.csv", frames, ["time", "station_code", "station_name", "source_kind"])
    return {f"{kind}_events": len(rows) for kind, rows in events.items()}


class DigitReplayAudit:
    """Summarize observed color problems without inventing a replacement state."""

    def __init__(self, station_code: str, track_timeout: float = 600):
        self.station_code = station_code
        self.track_timeout = track_timeout
        self.active: dict[tuple[str, str], dict[str, Any]] = {}
        self.issues: list[dict[str, Any]] = []

    def observe(self, time_text, kind, code, name, related, bits, value):
        from raw_signal_decode import digit_signal_aspect_code
        if kind not in {"signal", "track"}:
            return
        refs = [row for row in related if not row.get("qualifier")]
        reason = ""
        if kind == "signal":
            refs = [row for row in refs if digit_signal_aspect_code(
                row["relation_suffix"], row.get("map_function_type", 0), row.get("map_attach", 0)) is not None]
            readings = [bits.get(int(row["digit_bit_position"])) for row in refs]
            if readings and all(reading == 0 for reading in readings):
                reason = "信号灯色码位全部为0"
            elif readings and all(reading is not None for reading in readings) and value == -1:
                reason = "信号灯色码位冲突"
        else:
            refs = [row for row in refs if row["relation_suffix"] in {"H", "QH"}]
            if value == 1:
                reason = "区段持续红光带"
        key = kind, name
        previous = self.active.get(key)
        if previous and previous["category"] != reason:
            self._close(key, time_text, ended=True)
        if not reason:
            return
        if key not in self.active:
            evidence = "、".join(
                f"{row['digit_name']}[位{row['digit_bit_position']}]={bits.get(int(row['digit_bit_position']))}"
                for row in refs)
            self.active[key] = dict(time=time_text, last=time_text, frames=0, category=reason,
                                    kind=kind, code=code, name=name, evidence=evidence)
        self.active[key]["frames"] += 1
        self.active[key]["last"] = time_text

    def _close(self, key, end, ended=False):
        item = self.active.pop(key)
        duration = max(0, (datetime.fromisoformat(end) - datetime.fromisoformat(item["time"])).total_seconds())
        if item["kind"] == "track" and duration <= self.track_timeout:
            return
        if item["category"] == "信号灯色码位全部为0":
            description = f"{item['name']}：所有已映射灯色码位均为0，日志没有给出有效灯色，地图显示未知。"
        elif item["kind"] == "signal":
            description = f"{item['name']}：日志同时给出不同灯色，地图显示未知。"
        else:
            description = (f"{item['name']}：日志中的红光码位持续有效，地图据此显示红光带。"
                           f"已超过轨道占用提示阈值{self.track_timeout:g}秒。")
        detail = (description + f"\n时间范围：{item['time']} 至 {end}，持续{duration:.3f}秒，"
                  f"共{item['frames']}帧；" + ("该段监测记录结束。" if ended else "截至日志末尾仍持续。")
                  + "\n码位证据：" + item["evidence"]
                  + "\n请核对采集数据与现场表示；本条记录不直接判定设备故障。")
        self.issues.append(dict(time=item["time"], end_time=end, severity="warning",
                                category=item["category"], point=item["evidence"],
                                device_name=item["name"], object_name=item["name"],
                                object_code=item["code"], element_type=item["kind"],
                                station_code=self.station_code, detail=detail))

    def finish(self):
        for key in list(self.active):
            self._close(key, self.active[key]["last"])
        return self.issues


def _analyze_digit_raw(args: argparse.Namespace) -> dict[str, Any]:
    """Replay a CL01 search export using a Digit INI and the loaded map."""
    from map_digit_relation import (
        ELEMENT_MAPPING_FIELDS, build_element_mapping, build_relations, load_map_devices,
        find_digit_stations, load_switch_aliases, order_map_devices,
    )
    from tyd_digit_parser import (
        build_result, load_digit, load_messages, packet_change_records,
        packet_full_bits, write_full_signal_matrix,
    )

    output_dir = Path(args.output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    digit_path = Path(args.raw_signal_config)
    raw_logs = getattr(args, "logs", None) or getattr(args, "log", None) or []
    log_paths = (
        [Path(raw_logs)]
        if isinstance(raw_logs, (str, Path))
        else [Path(value) for value in raw_logs]
    )
    if len(log_paths) > 1:
        raise ValueError("Digit INI 模式当前只支持一份搜索结果或原始日志")
    points = load_digit(digit_path)
    devices = load_map_devices(args.map, args.station_code[0])
    # Original Digit exports are stored under their station/yard directory.
    # Use an exact normalized directory name to retain yard identity when the
    # seven-digit map contains several yards with repeated device names.
    from map_digit_relation import canonical_name
    directory_names = {canonical_name(part) for part in digit_path.resolve().parts[:-1]}
    with sqlite3.connect(f"{Path(args.map).resolve().as_uri()}?mode=ro", uri=True) as conn:
        map_stations = [(str(code), str(name)) for code, name in conn.execute(
            "SELECT code,name FROM t_station WHERE code LIKE ?",
            (args.station_code[0][:7] + "%",),
        )]
        yard_matches = [(code, name) for code, name in map_stations
                        if canonical_name(name) in directory_names]
    expected_name = re.sub(r"digit$", "", digit_path.stem, flags=re.IGNORECASE)
    if (expected_name and canonical_name(expected_name) == canonical_name(digit_path.parent.name)
            and canonical_name(expected_name) not in {canonical_name(name) for _, name in map_stations}):
        raise ValueError(f"Digit配置属于{expected_name}，与所选地图/站码{args.station_code[0]}不匹配，请重新选择站场")
    if not yard_matches:
        yard_matches = [(station["code"], station["name"])
                        for station in find_digit_stations(digit_path, args.map)
                        if station["station_code"] == args.station_code[0][:7]]
    replay_station = args.station_code[0] + "00"
    replay_name = args.station_code[0]
    if len(yard_matches) == 1:
        replay_station, replay_name = yard_matches[0]
        devices = [device for device in devices if device["map_code"].startswith(replay_station)]
    devices = order_map_devices(devices, digit_path)
    relations, relation_summaries = build_relations(
        devices, points, load_switch_aliases(digit_path)
    )
    mapping_rows, mapping_issues, mapping_report = build_element_mapping(
        devices, relations, relation_summaries, digit_path,
    )
    from export_digit_code_map import group_relations, write_code_map
    code_map_output = write_code_map(
        group_relations(relations),
        args.station_code[0][:7],
        getattr(args, "mapcode_dir", "mapcode"),
        station_name=replay_name,
        full_station_code=replay_station,
        source_station_code=mapping_report.get("source_station", ""),
    )
    mapping_report["code_map_file"] = str(code_map_output.resolve())
    source_code = mapping_report.get("source_station", "")
    expected_source = source_code if re.fullmatch(r"[A-Za-z0-9]+", source_code) else None
    packets, invalid = (load_messages(
        log_paths[0], expected_source_code=expected_source,
        source_format=getattr(args, "signal_source", "auto"), allow_empty=True,
    ) if log_paths else ([], []))
    mapping_only = not packets
    tyd_result = build_result(points, packets, invalid)
    tyd_result["report"]["station"].update(name=replay_name, map_station_code=replay_station)
    write_full_signal_matrix(output_dir / "full_signal_by_time.csv", points, packets)
    for issue in mapping_issues:
        issue["station_code"] = replay_station
    primary_by_device: dict[tuple[str, str, str], list[dict[str, Any]]] = {}
    for relation in relations:
        if not relation["is_primary"]:
            continue
        key = (
            relation["map_type"], relation["map_code"], relation["map_name"]
        )
        primary_by_device.setdefault(key, []).append(relation)

    states: dict[int, int] = {}
    frame_rows: list[dict[str, Any]] = []
    replay_audit = DigitReplayAudit(replay_station, getattr(args, "track_occupied_timeout", 600))
    for packet in packets:
        if getattr(args, "raw_signal_full_only", False) and packet.kind != "full":
            continue
        if packet.kind == "full":
            states.clear()
        updates = (
            list(packet_full_bits(packet)) if packet.kind == "full"
            else [(position, value) for _, position, value in packet_change_records(packet)]
        )
        for position, value in updates:
            states[position] = value
        type_maps = {
            "signal": {},
            "switch": {},
            "track": {},
        }
        switch_occupancy = {}
        audited: set[tuple[str, str]] = set()
        for (map_type, code, name), related in primary_by_device.items():
            type_maps[map_type][name] = _digit_replay_value(
                map_type, related, states
            )
            if (map_type, name) not in audited:
                replay_audit.observe(packet.log_time, map_type, code, name, related,
                                     states, type_maps[map_type][name])
                audited.add((map_type, name))
            if map_type == "switch":
                switch_occupancy[name] = _digit_switch_occupancy(related, states)
        packet_rows = {
            "signal_value_map": json.dumps(type_maps["signal"], ensure_ascii=False),
            "switch_value_map": json.dumps(type_maps["switch"], ensure_ascii=False),
            "rail_value_map": json.dumps(type_maps["track"], ensure_ascii=False),
            "switch_occupy_map": json.dumps(switch_occupancy, ensure_ascii=False),
        }
        frame_rows.append({
            "time": packet.log_time,
            "station_code": replay_station,
            "station_name": replay_name,
            "source_kind": "raw_interop",
            **packet_rows,
        })

    state_issues = replay_audit.finish()
    write_csv(
        output_dir / "frame_state_maps.csv",
        frame_rows,
        [
            "time", "station_code", "station_name", "source_kind",
            "signal_value_map", "switch_value_map", "rail_value_map", "switch_occupy_map",
        ],
    )
    write_csv(
        output_dir / "anomalies.csv",
        [*tyd_result["report"]["anomalies"], *mapping_issues, *state_issues],
        ["time", "severity", "category", "point", "device_name", "detail",
         "station_code", "object_code", "object_name", "element_type", "end_time"],
    )
    write_csv(
        output_dir / "element_mapping.csv",
        mapping_rows,
        ELEMENT_MAPPING_FIELDS,
    )
    write_csv(
        output_dir / "change_events.csv",
        tyd_result["events"],
        [
            "time", "packet_time", "source_ip", "source_port", "sequence",
            "line", "record_index", "bit_position", "digit_index", "digit_ad",
            "device_name", "point_type", "unit", "inverted", "raw_value",
            "logical_value", "state",
        ],
    )
    for filename in (
        "route_events.csv", "route_element_index.csv",
    ):
        (output_dir / filename).write_text("", encoding="utf-8")
    event_counts = export_raw_replay_events(output_dir, frame_rows, devices)
    (output_dir / "raw_signal_decode_report.json").write_text(
        json.dumps(tyd_result["report"], ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    (output_dir / "mapping_report.json").write_text(
        json.dumps(mapping_report, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    report = {
        "mapping_only": mapping_only,
        "message": "映射码位已输出；没有有效信号报文，未生成回放帧" if mapping_only else "映射与回放分析完成",
        "generated_at": iso(datetime.now()),
        "map": str(Path(args.map).resolve()),
        "station_prefix": args.station_code[0],
        "raw_signal_summary": {
            "uniqueFrames": len(packets),
            "fullFrames": sum(packet.kind == "full" for packet in packets),
            "changeFrames": sum(packet.kind == "change" for packet in packets),
            "duplicateRecords": 0,
            "firstLogTime": packets[0].log_time if packets else "",
            "lastLogTime": packets[-1].log_time if packets else "",
            "mappingMode": "Digit file order to packet bit position",
        },
        "stations": {
            replay_station: {
                "station_name": replay_name,
                "first_time": packets[0].log_time if packets else "",
                "last_time": packets[-1].log_time if packets else "",
                "frames": len(packets),
                "source_frames": {"raw_interop": len(packets)},
                "routes": 0,
                "actual_routes": 0,
                "candidate_routes": 0,
                "unresolved_routes": 0,
            }
        },
        "totals": {
            "frames": len(frame_rows),
            **event_counts,
            "routes": 0,
            "route_elements": 0,
            "anomalies": len(tyd_result["report"]["anomalies"]) + len(mapping_issues) + len(state_issues),
            "state_issues": len(state_issues),
            "mapping_devices": mapping_report["devices"],
            "mapping_relations": mapping_report["relations"],
            "mapping_issues": mapping_report["issues"],
            "duplicate_input_frames": 0,
        },
    }
    (output_dir / "summary.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    return report


def analyze(args: argparse.Namespace) -> dict[str, Any]:
    signal_source = getattr(args, "signal_source", "auto")
    signal_api_url = str(getattr(args, "signal_api_url", "") or "").strip()
    if signal_source not in ("auto", "signal_api", "yd", "tdcs", "whole_pack_hex", "record"):
        raise ValueError(f"不支持的信号来源: {signal_source}")
    if signal_source == "signal_api" and not signal_api_url:
        raise ValueError("信号回放接口模式必须提供接口地址")
    # Direct CL01/TDCS whole_pack_hex replay mode.  Keep this path independent
    # from PostgreSQL and the legacy route inference pipeline; the map panel can
    # consume the exported frame_state_maps.csv directly.
    raw_config = str(getattr(args, "raw_signal_config", "") or "").strip()
    if signal_api_url or signal_source in ("yd", "tdcs"):
        raw_config = ""
    elif signal_source in ("whole_pack_hex", "record") and not raw_config:
        raise ValueError("所选原始信号来源必须提供站场配置 JSON 或 Digit INI")
    if raw_config:
        if Path(raw_config).suffix.lower() == ".ini":
            return _analyze_digit_raw(args)
        from raw_signal_decode import build_data, raw_state_map_value, export_full_signal_matrix
        raw_logs = getattr(args, "logs", None) or getattr(args, "log", "")
        raw = build_data(raw_logs, raw_config, full_only=getattr(args, "raw_signal_full_only", False), source_format=signal_source)
        output_dir = Path(args.output_dir)
        output_dir.mkdir(parents=True, exist_ok=True)
        export_full_signal_matrix(raw, output_dir / "full_signal_by_time.csv")
        station = raw["station"]; prefix = station["code"][:7]
        rows = []
        by_kind = {"signal": "signal_value_map", "switch": "switch_value_map", "track": "track_value_map"}
        for frame in raw["frames"]:
            maps = {key: {} for key in by_kind.values()}
            for device, state in zip(raw["devices"], frame["states"]):
                maps[by_kind[device["kind"]]][device["name"]] = raw_state_map_value(device, state)
            rows.append({"time": frame["logTime"], "station_code": station["code"],
                         "station_name": station["name"], "source_kind": "raw_interop",
                         "signal_value_map": json.dumps(maps["signal_value_map"], ensure_ascii=False),
                         "switch_value_map": json.dumps(maps["switch_value_map"], ensure_ascii=False),
                         "rail_value_map": json.dumps(maps["track_value_map"], ensure_ascii=False),
                         "raw_signal_value_map": json.dumps(maps["signal_value_map"], ensure_ascii=False)})
        write_csv(output_dir / "frame_state_maps.csv", rows,
                  ["time", "station_code", "station_name", "source_kind", "signal_value_map",
                   "switch_value_map", "rail_value_map", "raw_signal_value_map"])
        write_csv(
            output_dir / "anomalies.csv",
            raw_anomaly_rows(raw),
            [
                "time", "station_code", "category", "object_name",
                "source_ip", "source_port", "detail",
            ],
        )
        write_csv(
            output_dir / "discarded_messages.csv",
            raw_discarded_message_rows(raw),
            [
                "time", "station_code", "category", "source_file", "source_line",
                "source_ip", "source_port", "sequence", "whole_pack_hex", "kept_source",
                "kept_whole_pack_hex", "reason",
            ],
        )
        from map_digit_relation import ELEMENT_MAPPING_FIELDS, load_map_devices
        event_counts = export_raw_replay_events(
            output_dir, rows, load_map_devices(args.map, prefix)
        )
        write_csv(
            output_dir / "element_mapping.csv",
            [],
            ELEMENT_MAPPING_FIELDS,
        )
        (output_dir / "mapping_report.json").write_text(
            json.dumps({"devices": 0, "relations": 0, "issues": 0,
                        "note": "JSON码位配置没有关联的Digit/CONDLL文件"},
                       ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        for filename in ("route_events.csv", "route_element_index.csv"):
            (output_dir / filename).write_text("", encoding="utf-8")
        write_csv(output_dir / "change_events.csv", raw["change_events"],
                  ["time", "packet_time", "source_ip", "source_port", "source_file", "source_line",
                   "sequence", "record_index", "bit_position", "device_name", "raw_value", "state"])
        compact_raw_report = {
            key: value for key, value in raw.items() if key != "frames"
        }
        compact_raw_report["framesExported"] = len(raw["frames"])
        (output_dir / "raw_signal_decode_report.json").write_text(
            json.dumps(compact_raw_report, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        report = dict(raw["summary"])
        report["stations"] = {station["code"]: {"station_name": station["name"],
            "first_time": raw["summary"].get("firstLogTime"), "last_time": raw["summary"].get("lastLogTime"),
            "frames": len(raw["frames"]), "source_frames": {"raw_interop": len(raw["frames"])},
            "routes": 0, "actual_routes": 0, "candidate_routes": 0, "unresolved_routes": 0}}
        report.update({"generated_at": iso(datetime.now()), "map": str(Path(args.map).resolve()),
                       "station_prefix": prefix, "raw_signal_summary": raw["summary"],
                       "totals": {"frames": len(raw["frames"]), **event_counts, "routes": 0, "route_elements": 0, "anomalies": len(raw["issues"]),
                                  "duplicate_input_frames": raw["summary"].get("duplicateRecords", 0)}})
        (output_dir / "summary.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        return report
    # API responses are converted to TDCS logs regardless of the local selector.
    if signal_api_url:
        signal_source = "tdcs"
    # 在线回放会在下方把接口快照转换成临时日志，因此只在本地模式
    # 校验日志路径。这样也不会让界面里残留的失效路径阻止接口请求。
    log_paths = [] if signal_api_url else normalize_log_paths(args)
    input_log_paths = list(log_paths)
    map_path, output_dir = Path(args.map), Path(args.output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    requested_codes = args.station_code or []
    direct_history_code_maps: dict[str, dict[int, list[str]]] | None = None
    if signal_api_url:
        if len(requested_codes) != 1:
            raise ValueError("信号回放接口模式必须提供一个7位站码")
        records, response = fetch_history_signal_data(
            signal_api_url, requested_codes[0], args.signal_api_start_ts,
            args.signal_api_end_ts, getattr(args, "signal_api_timeout", 30.0),
            getattr(args, "signal_api_user", ""), getattr(args, "signal_api_password", ""),
        )
        direct_history_code_maps = code_maps_from_history_records(
            records, requested_codes[0]
        )
        generated_log, generated_cache = write_history_signal_inputs(
            records, output_dir, requested_codes[0], response,
        )
        log_paths = [generated_log]
        input_log_paths = list(log_paths)
        args.logs = [str(generated_log)]
        args.log = str(generated_log)
        args.code_map_json = str(generated_cache)
        args.filter_station_logs = False
    station_prefixes = [x for x in requested_codes if len(x) == 7 and x.isdigit()]
    if station_prefixes:
        if len(requested_codes) != 1:
            raise ValueError("站级分析一次只允许输入一个7位站码")
        station_prefix = station_prefixes[0]
        if getattr(args, "filter_station_logs", False):
            log_paths, filtered_log_counts = filter_log_paths_for_station(
                log_paths, args.encoding, station_prefix, output_dir, signal_source
            )
        else:
            filtered_log_counts = {}
        station_codes = discover_station_codes(log_paths, args.encoding, station_prefix, signal_source)
    else:
        station_prefix = ""
        filtered_log_counts = {}
        if signal_source != "auto":
            discovered_codes = discover_station_codes(log_paths, args.encoding, signal_source=signal_source)
            station_codes = [code for code in discovered_codes if not requested_codes or code in requested_codes]
        else:
            station_codes = requested_codes or discover_station_codes(log_paths, args.encoding)
    if not station_codes:
        detail = f"（7位站码 {station_prefix}）" if station_prefix else ""
        source_detail = f"（所选信号来源 {signal_source}）" if signal_source != "auto" else ""
        raise ValueError("日志中未发现匹配的 replayYDSignal 或 TDCS 状态快照" + detail + source_detail)
    if direct_history_code_maps is not None:
        code_maps = direct_history_code_maps
        code_map_source = "信号回放接口快照键值（未加载码位表）"
    elif args.code_map_json:
        code_maps = load_code_maps_from_json(Path(args.code_map_json), station_codes)
        code_map_source = str(Path(args.code_map_json).resolve())
    else:
        code_maps = load_code_maps_from_pg(args, station_codes)
        tdcs_table = getattr(args, "pg_tdcs_table", "t_tdcs_signal_code_map")
        code_map_source = (
            f"postgresql://{args.pg_user}@{args.pg_host}:{args.pg_port}/{args.pg_db}/"
            f"{args.pg_schema}.{args.pg_table}+{args.pg_schema}.{tdcs_table}"
        )
    missing_db = [x for x in station_codes if x not in code_maps]
    if missing_db:
        raise ValueError("码位表中找不到站场: " + ", ".join(missing_db))

    conn = open_map(map_path)
    try:
        topologies = {code: StationTopology(conn, code) for code in station_codes}
        station_topology = StationTopology(conn, station_prefix) if station_prefix else None
    finally:
        conn.close()

    anomalies: list[dict[str, Any]] = []
    mapping_report: dict[str, Any] = {}
    for station in station_codes:
        cm, topo = code_maps[station], topologies[station]
        missing_signals = [x for x in cm.get(3, []) if x not in topo.signals_by_name]
        missing_switches = [x for x in cm.get(2, []) if x not in topo.switch_code_by_name]
        map_track_names = {e.track_name for e in topo.edges}
        missing_tracks = [x for x in cm.get(12, []) if x not in map_track_names]
        mapping_report[station] = {
            "station_name": topo.station_name,
            "code_map_counts": {str(k): len(v) for k, v in cm.items()},
            "map_counts": {"signals": len(topo.signals_by_name), "switches": len(topo.switch_name_by_code),
                           "track_circuit_edges": len(topo.edges), "track_circuit_names": len(map_track_names)},
            "missing_in_map": {"signals": missing_signals, "switches": missing_switches, "track_circuits": missing_tracks},
        }
        for category, names in (("信号机码位未匹配地图", missing_signals),
                                ("道岔码位未匹配地图", missing_switches),
                                ("轨道电路码位未匹配地图", missing_tracks)):
            for name in names:
                anomalies.append({"time": "", "station_code": station, "category": category,
                                  "object_name": name, "detail": "码位名称在 .map 对应对象中不存在"})

    previous: dict[str, tuple[list[int], list[int], list[int]]] = {}
    previous_raw_signals: dict[str, list[int]] = {}
    signal_events: list[dict[str, Any]] = []
    switch_events: list[dict[str, Any]] = []
    track_events: list[dict[str, Any]] = []
    frame_rows: list[dict[str, Any]] = []
    frame_state_rows: list[dict[str, Any]] = []
    open_attempts: list[dict[str, Any]] = []
    pending_signal: dict[tuple[str, str], dict[str, Any]] = {}
    signal_toggle_history: dict[tuple[str, str], deque[tuple[datetime, int]]] = defaultdict(
        lambda: deque(maxlen=3)
    )
    pending_switch4: dict[tuple[str, str], datetime] = {}
    pending_occupied: dict[tuple[str, str], datetime] = {}
    frame_count: dict[str, int] = defaultdict(int)
    source_frame_count: dict[str, dict[str, int]] = defaultdict(lambda: defaultdict(int))
    unique_frames: dict[str, set[tuple[bytes, bytes, bytes]]] = defaultdict(set)
    first_time: dict[str, datetime] = {}
    last_time: dict[str, datetime] = {}
    station_signal_states: dict[str, int] = {}
    station_signal_raw_states: dict[str, int] = {}
    station_signal_present_codes: set[str] = set()
    station_switch_states: dict[str, int] = {}
    seen_input_frames: set[tuple[datetime, str, str]] = set()
    duplicate_input_frames = 0

    for timestamp, source_index, line_number, line, source_kind, match in iter_log_records(log_paths, args.encoding, signal_source):
            if match.group("station") not in code_maps:
                continue
            station = match.group("station")
            cm = code_maps[station]
            if source_kind == "tdcs":
                light_map = parse_java_value_map(match.group("lights"))
                switch_map = parse_java_value_map(match.group("switches"))
                rail_map = parse_java_value_map(match.group("rails"))
                switch_occupy_map = parse_java_value_map(match.group("switch_occupies") or "{}")
                raw_aa = [light_map.get(name, 1) for name in cm.get(3, [])]
                aa = [
                    normalize_tdcs_signal_value(raw_value)
                    for name, raw_value in zip(cm.get(3, []), raw_aa)
                ]
                bb = [switch_map.get(name, 2) for name in cm.get(2, [])]
                cc = [rail_map.get(name, 0) for name in cm.get(12, [])]
                raw_signal_map = {name: light_map.get(name, 1) for name in cm.get(3, [])}
                raw_switch_map = {name: switch_map.get(name, 2) for name in cm.get(2, [])}
                raw_rail_map = {name: rail_map.get(name, 0) for name in cm.get(12, [])}
                raw_switch_occupy_map = {
                    name: switch_occupy_map.get(name, 0) for name in cm.get(2, [])
                }
                fingerprint = hashlib.sha256(
                    (match.group("lights") + match.group("switches") + match.group("rails")).encode("utf-8")
                ).hexdigest()
            else:
                fingerprint = match.group("hex").replace(" ", "").upper()
                try:
                    aa, bb, cc = parse_frame(match.group("hex"))
                    raw_aa = list(aa)
                except ValueError as exc:
                    anomalies.append({"time": iso(timestamp), "station_code": station, "category": "帧格式错误",
                                      "object_name": "", "detail":
                                      f"{log_paths[source_index].name} 第{line_number}行: {exc}"})
                    continue
                raw_signal_map = dict(zip(cm.get(3, []), raw_aa))
                raw_switch_map = dict(zip(cm.get(2, []), bb))
                raw_rail_map = dict(zip(cm.get(12, []), cc))
                raw_switch_occupy_map = {}
            input_key = (timestamp, station, fingerprint)
            if input_key in seen_input_frames:
                duplicate_input_frames += 1
                continue
            seen_input_frames.add(input_key)
            first_time.setdefault(station, timestamp)
            last_time[station] = timestamp
            lengths = (("AA", aa, cm.get(3, [])), ("BB", bb, cm.get(2, [])), ("CC", cc, cm.get(12, [])))
            bad = False
            for section, values, names in lengths:
                if len(values) != len(names):
                    anomalies.append({"time": iso(timestamp), "station_code": station, "category": "码位长度不一致",
                                      "object_name": section, "detail": f"帧={len(values)}, 码位表={len(names)}"})
                    bad = True
            if bad:
                continue
            frame_rows.append({
                "time": iso(timestamp), "station_code": station,
                "station_name": topologies[station].station_name,
                "source_kind": source_kind,
            })
            frame_state_rows.append({
                "time": iso(timestamp), "station_code": station, "station_name": topologies[station].station_name,
                "source_kind": source_kind,
                "signal_value_map": json.dumps(raw_signal_map, ensure_ascii=False),
                "switch_value_map": json.dumps(raw_switch_map, ensure_ascii=False),
                "rail_value_map": json.dumps(raw_rail_map, ensure_ascii=False),
                "switch_occupy_map": json.dumps(raw_switch_occupy_map, ensure_ascii=False),
            })
            frame_count[station] += 1
            source_frame_count[station][source_kind] += 1
            unique_frames[station].add((bytes(aa), bytes(bb), bytes(cc)))
            current = (aa, bb, cc)
            old = previous.get(station)
            topo = topologies[station]
            for name, value, raw_value in zip(cm.get(3, []), aa, raw_aa):
                signal_code = topo.signals_by_name.get(name, {}).get("code", "")
                if signal_code:
                    station_signal_present_codes.add(signal_code)
                    station_signal_states[signal_code] = value
                    station_signal_raw_states[signal_code] = raw_value
            for name, value in zip(cm.get(2, []), bb):
                switch_code = topo.switch_code_by_name.get(name, "")
                if switch_code:
                    station_switch_states[switch_code] = value
            groups = (
                ("signal", cm.get(3, []), aa, old[0] if old else None, SIGNAL_LABEL, signal_events),
                ("switch", cm.get(2, []), bb, old[1] if old else None, SWITCH_LABEL, switch_events),
                ("track", cm.get(12, []), cc, old[2] if old else None, TRACK_LABEL, track_events),
            )
            for kind, names, values, old_values, labels, target in groups:
                for index, (name, value) in enumerate(zip(names, values)):
                    prior = old_values[index] if old_values is not None else None
                    # Persist every device's first state so full-station replay can
                    # render equipment that never changes during the log window.
                    raw_prior = None
                    raw_value = None
                    if kind == "signal":
                        old_raw = previous_raw_signals.get(station)
                        raw_prior = old_raw[index] if old_raw is not None else None
                        raw_value = raw_aa[index]
                    if not should_emit_device_state(prior, value) and not (
                        kind == "signal" and should_emit_device_state(raw_prior, raw_value)
                    ):
                        continue
                    event = {
                        "time": iso(timestamp), "station_code": station, "station_name": topo.station_name,
                        "source_kind": source_kind,
                        "object_name": name,
                        "object_code": (
                            topo.signals_by_name.get(name, {}).get("code", "") if kind == "signal" else
                            topo.switch_code_by_name.get(name, "") if kind == "switch" else
                            ",".join(topo.track_codes_by_name.get(name, []))
                        ),
                        "index": index, "old_value": "" if prior is None else prior,
                        "new_value": value, "old_state": "初始" if prior is None else labels.get(prior, f"未知({prior})"),
                        "new_state": labels.get(value, f"未知({value})"),
                    }
                    if kind == "signal":
                        event["raw_old_value"] = "" if raw_prior is None else raw_prior
                        event["raw_new_value"] = raw_value
                    target.append(event)
                    key = (station, name)
                    if kind == "signal":
                        if prior != value and prior in SIGNAL_LABEL and value in SIGNAL_LABEL:
                            history = signal_toggle_history[key]
                            history.append((timestamp, value))
                            while history and (
                                timestamp - history[0][0]
                            ).total_seconds() > SIGNAL_RAPID_TOGGLE_WINDOW_SECONDS:
                                history.popleft()
                            if len(history) == 3:
                                first, middle, last = history
                                if first[1] == last[1] and first[1] != middle[1]:
                                    pattern = "关开关" if first[1] == 4 else "开关开"
                                    interval = (last[0] - first[0]).total_seconds()
                                    anomalies.append({
                                        "time": iso(last[0]),
                                        "station_code": station,
                                        "category": f"信号5秒内连续开关（{pattern}）",
                                        "object_name": name,
                                        "detail": (
                                            f"{SIGNAL_LABEL[first[1]]}={iso(first[0])}；"
                                            f"{SIGNAL_LABEL[middle[1]]}={iso(middle[0])}；"
                                            f"{SIGNAL_LABEL[last[1]]}={iso(last[0])}；"
                                            f"首末间隔={interval:.3f}秒"
                                        ),
                                    })
                        if value == 3 and prior != 3:
                            attempt = {"station": station, "name": name, "open": timestamp, "close": None,
                                       "initial": prior is None,
                                       "source_kind": source_kind,
                                       "signal_code": topo.signals_by_name.get(name, {}).get("code", ""),
                                       "raw_aspect": station_signal_raw_states.get(
                                           topo.signals_by_name.get(name, {}).get("code", ""), value
                                       ),
                                       "signal_states_by_code": station_signal_states.copy(),
                                       "signal_present_codes": station_signal_present_codes.copy(),
                                       "switch_states_by_code": station_switch_states.copy()}
                            open_attempts.append(attempt)
                            pending_signal[key] = attempt
                        elif value == 4 and prior == 3:
                            attempt = pending_signal.pop(key, None)
                            if attempt:
                                attempt["close"] = timestamp
                        # TDCS 的 0 表示未报码/未知初始状态；没有对应地图信号编码的
                        # 码位也只在映射报告中提示，二者均不反复制造运行告警。
                        if value not in SIGNAL_LABEL and value != 0 and event["object_code"]:
                            anomalies.append({"time": iso(timestamp), "station_code": station, "category": "未知信号值",
                                              "object_name": name, "detail": str(value)})
                    elif kind == "switch":
                        if value == 4:
                            pending_switch4[key] = timestamp
                        elif key in pending_switch4:
                            duration = (timestamp - pending_switch4.pop(key)).total_seconds()
                            if duration > args.switch_transition_timeout:
                                anomalies.append({"time": iso(timestamp), "station_code": station, "category": "道岔转换超时",
                                                  "object_name": name, "detail": f"持续 {duration:.3f} 秒"})
                        if value not in SWITCH_LABEL:
                            anomalies.append({"time": iso(timestamp), "station_code": station, "category": "未知道岔值",
                                              "object_name": name, "detail": str(value)})
                    else:
                        if value == 1:
                            pending_occupied[key] = timestamp
                        elif prior == 1 and value != 1:
                            pending_occupied.pop(key, None)
                        if value not in TRACK_LABEL:
                            anomalies.append({"time": iso(timestamp), "station_code": station, "category": "未知轨道值",
                                              "object_name": name, "detail": str(value)})
            previous[station] = current
            previous_raw_signals[station] = list(raw_aa)

    if signal_source != "auto" and not sum(frame_count.values()):
        raise ValueError(f"日志中未发现所选信号来源 {signal_source} 的有效状态快照，请检查来源选择和日志内容")

    for (station, name), attempt in pending_signal.items():
        duration = (last_time[station] - attempt["open"]).total_seconds()
        if duration > args.signal_open_timeout:
            anomalies.append({"time": iso(last_time[station]), "station_code": station, "category": "信号持续开放/日志未见关闭",
                              "object_name": name, "detail": f"已持续至少 {duration:.3f} 秒"})
    for (station, name), start in pending_switch4.items():
        duration = (last_time[station] - start).total_seconds()
        if duration > args.switch_transition_timeout:
            anomalies.append({"time": iso(last_time[station]), "station_code": station, "category": "道岔持续转换/四开",
                              "object_name": name, "detail": f"已持续至少 {duration:.3f} 秒"})
    for (station, name), start in pending_occupied.items():
        duration = (last_time[station] - start).total_seconds()
        if duration > args.track_occupied_timeout:
            anomalies.append({"time": iso(last_time[station]), "station_code": station, "category": "轨道持续占用/日志未见出清",
                              "object_name": name, "detail": f"已持续至少 {duration:.3f} 秒"})

    occupied_events: list[tuple[datetime, str, str]] = []
    track_occupied_times: dict[tuple[str, str], list[datetime]] = defaultdict(list)
    track_normal_times: dict[tuple[str, str], list[datetime]] = defaultdict(list)
    track_state_changes: dict[tuple[str, str], list[tuple[datetime, int]]] = defaultdict(list)
    for event in track_events:
        event_key = (event["station_code"], event["object_name"])
        event_time = parse_time(event["time"])
        track_state_changes[event_key].append((event_time, int(event["new_value"])))
        if is_track_occupancy_transition(event):
            occupied_time = event_time
            occupied_events.append((occupied_time, event["station_code"], event["object_name"]))
            track_occupied_times[event_key].append(occupied_time)
        elif event["new_value"] == 0:
            track_normal_times[event_key].append(event_time)

    route_rows: list[dict[str, Any]] = []
    route_element_rows: list[dict[str, Any]] = []

    def active_continuations(attempt: dict[str, Any]) -> list[dict[str, Any]]:
        """Return earlier signals belonging to the same cascading establishment.

        Interlocking indications normally open from the terminal side back towards
        the outer start signal. Requiring every member to remain open at the
        reference instant prevents a completed/released route from bridging into
        the new batch. A fixed internal adjacency guard prevents long-held unrelated
        signals from joining; topology direction and release order are checked later.
        """
        station = attempt["station"]
        opened = attempt["open"]
        eligible = sorted(
            (
                other for other in open_attempts
                if other is not attempt
                and other.get("station") == station
                and other.get("signal_code")
                and other["open"] <= opened
                and (other.get("close") is None or opened < other["close"])
            ),
            key=lambda other: other["open"],
            reverse=True,
        )
        result: list[dict[str, Any]] = []
        frontier = opened
        for other in eligible:
            if (frontier - other["open"]).total_seconds() > MAX_CASCADE_OPENING_GAP_SECONDS:
                break
            result.append(other)
            frontier = other["open"]
        return result

    for number, attempt in enumerate(open_attempts, 1):
        station, opened = attempt["station"], attempt["open"]
        topo = topologies[station]
        route_topo = station_topology or topo
        start_function_type = topo.signal_function_type_by_name.get(attempt["name"])
        start_attach = topo.signal_attach_by_name.get(attempt["name"], 0)
        open_raw_aspect = int(attempt.get("raw_aspect", 0) or 0)
        # 调车进路由调车信号机(function_type==5)办理,或由列调兼用
        # 信号(attach==1)以调车白灯(3)开放时办理。
        is_shunting_route = start_function_type == 5 or (
            (start_function_type in (2, 3) or start_attach == 1)
            and open_raw_aspect == 3
        )
        # 进站信号机(function_type==1)负责进路起于站外。
        is_entry_route = start_function_type == 1
        # 站内列车信号机(function_type==2/3,含列调兼用)以列车灯位(2)开放,
        # 负责出站/转发等由站内放行的列车进路。
        is_departure_route = (
            (start_function_type in (2, 3) or start_attach == 1)
            and open_raw_aspect == 2
        )
        route_mode = (
            "调车" if is_shunting_route else
            "列车进站" if is_entry_route else
            "列车出站" if is_departure_route else
            "未确定"
        )
        route_key = f"{station}|{attempt['name']}|{iso(opened)}"
        route_id = "RT-" + station + "-" + hashlib.sha256(route_key.encode("utf-8")).hexdigest()[:16].upper()
        previous_same_attempt = max(
            (
                other for other in open_attempts
                if other is not attempt
                and other.get("station") == station
                and other.get("signal_code") == attempt.get("signal_code")
                and other["open"] < opened
            ),
            key=lambda other: other["open"],
            default=None,
        )
        continuation_attempts = active_continuations(attempt)
        continuation_codes = {item["signal_code"] for item in continuation_attempts}
        continuation_keys = {
            (item["signal_code"], iso(item["open"])) for item in continuation_attempts
        }
        candidates = route_topo.candidates(
            attempt["signal_code"], attempt["switch_states_by_code"],
            args.max_route_depth, args.max_candidates, continuation_codes,
            attempt["signal_states_by_code"], is_shunting_route,
        )
        # A route can be established well before the train starts moving. Keep
        # matching until one window after the observed signal replacement so a
        # long-held route is not left as a candidate despite later red-light-band
        # evidence. For a signal still open at log end, retain the configured
        # window from its establishment time.
        window_anchor = attempt.get("close") or opened
        window_end = max(opened, window_anchor) + timedelta(seconds=args.route_window)
        fallback_occurrences = [
            (time, event_station, name) for time, event_station, name in occupied_events
            if event_station.startswith(station[:7]) and opened <= time <= window_end
        ]
        scored = []
        for candidate in candidates:
            path_keys = list(dict.fromkeys(
                (code[:9], name) for code, name in zip(candidate.track_codes, candidate.track_names)
            ))
            state_backed, state_occurrences, state_start, state_end = state_bound_candidate_occupancy(
                path_keys, opened, track_state_changes
            )
            if (
                state_start is not None
                and previous_same_attempt is not None
                and state_start <= previous_same_attempt["open"]
            ):
                state_start = opened
            available_occurrences = state_occurrences if state_backed else fallback_occurrences
            matched, relevant, direction = match_candidate(
                candidate,
                [(event_station, name) for _, event_station, name in available_occurrences],
                [time for time, _, _ in available_occurrences],
            )
            evidence_occurrences: list[tuple[datetime, str, str]] = []
            occurrences_by_key: dict[tuple[str, str], deque] = defaultdict(deque)
            for occurrence in available_occurrences:
                occurrences_by_key[occurrence[1:]].append(occurrence)
            evidence_time = None
            for evidence_key in relevant:
                available = occurrences_by_key[evidence_key]
                while available and evidence_time is not None and available[0][0] < evidence_time:
                    available.popleft()
                if available:
                    occurrence = available.popleft()
                    evidence_occurrences.append(occurrence)
                    evidence_time = occurrence[0]
            scored.append((
                matched, -len(candidate.track_names), candidate, relevant, direction,
                evidence_occurrences, state_backed, state_start, state_end,
            ))
        scored.sort(key=lambda x: (x[0], x[1]), reverse=True)
        best = scored[0] if scored else None
        approach_names, approach_codes = route_topo.approach_tracks(
            attempt["signal_code"], attempt["switch_states_by_code"]
        )
        if best:
            (
                matched, _, candidate, relevant, direction, evidence_occurrences,
                state_backed, state_start, state_end,
            ) = best
            relevant_set = set(relevant)
            evidence_codes = [
                code for code, name in zip(candidate.track_codes, candidate.track_names)
                if (code[:9], name) in relevant_set
            ]
            route_path_keys = list(dict.fromkeys(
                (code[:9], name) for code, name in zip(candidate.track_codes, candidate.track_names)
            ))
            # 调车进路的末端目的区段 = 路径物理终点区段(终点信号前一段),
            # 用它来划定"外方走行区段",避免把中途咽喉区段误当末端。
            if is_shunting_route and route_path_keys:
                row_shunt_terminal = route_path_keys[-1][1]
            else:
                row_shunt_terminal = ""
            # 调车进路路径上的全部区段 (station, name) 列表(用于结束判定逐个取
            # 占用后出清时刻,不依赖 evidence 匹配子集,避免遗漏路径上未被 LCS
            # 匹配到的区段)。
            row_shunt_path_names = list(route_path_keys) if is_shunting_route else []
            path_evidence_keys = list(route_path_keys)
            if direction == "反向":
                path_evidence_keys.reverse()
            terminal_evidence_key = next(
                (key for key in reversed(path_evidence_keys) if key in relevant_set),
                None,
            )
            entry_release_boundary_key = (
                route_path_keys[-2]
                if is_entry_route and candidate.end_signal_codes and len(route_path_keys) >= 2
                else None
            )
            departure_release_boundary_key = (
                (
                    terminal_evidence_key
                    if candidate.end_signal_codes
                    else route_path_keys[-1] if route_path_keys else None
                )
                if is_departure_route
                else None
            )
            is_through_route = (
                is_entry_route
                and bool(candidate.passed_signal_codes)
                and not candidate.end_signal_codes
            )
            through_release_boundary_key = (
                route_path_keys[-1] if is_through_route and route_path_keys else None
            )
            candidate_route_mode = "列车通过" if is_through_route else route_mode
            group_signal_attempts: set[tuple[str, str]] = set()
            for passed_code in candidate.passed_signal_codes:
                active_attempts = [
                    item for item in open_attempts
                    if item is not attempt
                    and item.get("station") == station
                    and item.get("signal_code") == passed_code
                    and item["open"] <= opened
                    and (item.get("close") is None or opened < item["close"])
                ]
                if active_attempts:
                    member = max(active_attempts, key=lambda item: item["open"])
                    group_signal_attempts.add((passed_code, iso(member["open"])))
            terminal_evidence_occurrence = next(
                (
                    occurrence for occurrence in evidence_occurrences
                    if terminal_evidence_key is not None
                    and occurrence[1:] == terminal_evidence_key
                ),
                None,
            )
            route_kind = "实际走行进路" if matched else "候选进路"
            if matched >= 2 and matched / max(1, len(set(candidate.track_names))) >= 0.5:
                confidence = "高"
            elif matched >= 1 or len(candidates) == 1:
                confidence = "中"
            else:
                confidence = "低"
            alternative_paths = ["→".join(item[2].track_names) for item in scored[1:4]]
            note_parts = [f"占用匹配方向={direction}"]
            if state_backed and state_start is not None:
                note_parts.append(f"路径锁闭于{iso(state_start)}建立，作为进路开始")
            elif not state_backed:
                note_parts.append("路径锁闭状态不完整，占用匹配使用时间窗兜底")
            if not matched and state_end is not None:
                note_parts.append(f"路径锁闭于{iso(state_end)}全部解除，作为候选进路中止")
            if attempt["initial"]:
                note_parts.append("日志首帧已开放，开放时刻早于或等于日志起点")
            if candidate.ambiguous:
                note_parts.append("路径包含无法解释的道岔位置约束")
            if candidate.passed_signals:
                note_parts.append("同批开放中间信号=" + "→".join(candidate.passed_signals))
            if not candidate.end_signal_codes:
                note_parts.append(
                    "终点未识别：" + (
                        candidate.end_reason or "按道岔状态延伸至可达边界后仍无终点信号"
                    )
                )
            unknown_end_signals = [
                name for name, code in zip(candidate.end_signals, candidate.end_signal_codes)
                if code not in attempt.get("signal_present_codes", set())
            ]
            if unknown_end_signals:
                note_parts.append("终端信号无同期状态=" + "→".join(unknown_end_signals))
            if alternative_paths:
                note_parts.append("备选=" + " | ".join(alternative_paths))
            row = {
                "route_id": route_id, "route_sequence": number,
                "station_code": station, "station_name": topo.station_name,
                "signal_source": attempt.get("source_kind", ""),
                "open_signal_aspect": open_raw_aspect, "route_mode": candidate_route_mode,
                "open_signal": attempt["name"],
                "open_signal_code": attempt["signal_code"],
                "approach_track_circuits": "→".join(approach_names),
                "approach_track_circuit_codes": ",".join(approach_codes),
                "open_time": iso(opened), "close_time": iso(attempt["close"]),
                "end_signals": ",".join(candidate.end_signals),
                "end_signal_codes": ",".join(candidate.end_signal_codes),
                "end_flags": ",".join(candidate.end_flags),
                "end_reason": candidate.end_reason,
                "via_signals": ",".join(candidate.passed_signals),
                "via_signal_codes": ",".join(candidate.passed_signal_codes),
                "track_circuits": "→".join(
                    list(dict.fromkeys(approach_names + candidate.track_names))
                ),
                "track_circuit_codes": ",".join(
                    list(dict.fromkeys(approach_codes + candidate.track_codes))
                ),
                "required_switches": ",".join(candidate.requirements),
                "required_switch_codes": ",".join(
                    f"{code}={state}" for code, state in candidate.switch_requirements.items()
                ),
                "occupied_sequence": "→".join(name for _, name in relevant),
                "evidence_track_codes": ",".join(dict.fromkeys(evidence_codes)),
                "evidence_times": ",".join(iso(time) for time, _, _ in evidence_occurrences),
                "matched_occupancy_count": matched, "candidate_count": len(candidates),
                "route_kind": route_kind, "confidence": confidence, "notes": "; ".join(note_parts),
                "_open_signal_close_time": iso(attempt["close"]),
                "_passed_signal_codes": candidate.passed_signal_codes,
                "_logic_track_names": candidate.track_names,
                "_logic_track_codes": candidate.track_codes,
                "_logic_path_names": [name for name in candidate.track_names],
                "_evidence_occurrences": evidence_occurrences,
                "_terminal_evidence_occurrence": terminal_evidence_occurrence,
                "_shunt_terminal_name": row_shunt_terminal,
                "_shunt_path_names": row_shunt_path_names,
                "_is_shunting_route": is_shunting_route,
                "_is_entry_route": is_entry_route,
                "_entry_release_boundary_key": entry_release_boundary_key,
                "_is_departure_route": is_departure_route,
                "_departure_release_boundary_key": departure_release_boundary_key,
                "_is_through_route": is_through_route,
                "_through_release_boundary_key": through_release_boundary_key,
                "_fallback_release_boundary_key": terminal_evidence_key,
                "_group_signal_attempts": group_signal_attempts,
                "_state_route_start_time": state_start,
                "_state_route_end_time": state_end,
            }
        else:
            row = {
                "route_id": route_id, "route_sequence": number,
                "station_code": station, "station_name": topo.station_name,
                "signal_source": attempt.get("source_kind", ""),
                "open_signal_aspect": open_raw_aspect, "route_mode": route_mode,
                "open_signal": attempt["name"],
                "open_signal_code": attempt["signal_code"],
                "approach_track_circuits": "→".join(approach_names),
                "approach_track_circuit_codes": ",".join(approach_codes),
                "open_time": iso(opened), "close_time": iso(attempt["close"]),
                "end_signal_codes": "",
                "end_signals": "", "end_flags": "",
                "end_reason": "地图未找到起始信号对应的可用拓扑路径",
                "via_signals": "", "via_signal_codes": "",
                "track_circuits": "", "track_circuit_codes": "",
                "required_switches": "", "required_switch_codes": "",
                "occupied_sequence": "", "evidence_track_codes": "", "evidence_times": "",
                "matched_occupancy_count": 0, "candidate_count": 0,
                "route_kind": "未解析", "confidence": "低",
                "notes": "地图未找到起始信号对应的可用拓扑路径",
                "_open_signal_close_time": iso(attempt["close"]),
                "_passed_signal_codes": [],
                "_evidence_occurrences": [],
                "_terminal_evidence_occurrence": None,
                "_is_shunting_route": is_shunting_route,
                "_is_entry_route": is_entry_route,
                "_entry_release_boundary_key": None,
                "_is_departure_route": is_departure_route,
                "_departure_release_boundary_key": None,
                "_is_through_route": False,
                "_through_release_boundary_key": None,
                "_fallback_release_boundary_key": None,
                "_group_signal_attempts": continuation_keys,
                "_state_route_start_time": None,
                "_state_route_end_time": None,
            }
            anomalies.append({"time": iso(opened), "station_code": station, "category": "进路拓扑未解析",
                              "object_name": attempt["name"], "detail": row["notes"]})
        route_rows.append(row)

        def add_element(element_type: str, element_code: str, element_name: str, role: str,
                        required_state: str = "", evidence_time: str = "") -> None:
            route_element_rows.append({
                "route_id": route_id, "station_code": station, "station_name": topo.station_name,
                "open_time": iso(opened), "route_kind": row["route_kind"], "confidence": row["confidence"],
                "element_type": element_type, "element_code": element_code,
                "element_name": element_name, "role": role,
                "required_state": required_state, "evidence_time": evidence_time,
            })

        add_element("信号机", row["open_signal_code"], attempt["name"], "始端信号")
        for approach_name, approach_code in zip(approach_names, approach_codes):
            add_element("轨道电路", approach_code, approach_name, "始端信号外方接近区段")
        if best:
            for via_name, via_code in zip(candidate.passed_signals, candidate.passed_signal_codes):
                add_element("信号机", via_code, via_name, "同批开放中间信号")
            for end_index, (end_name, end_code) in enumerate(zip(
                candidate.end_signals, candidate.end_signal_codes
            )):
                flag = candidate.end_flags[end_index] if end_index < len(candidate.end_flags) else ""
                if flag == "土挡":
                    add_element("土挡", end_code, end_name, "终端土挡")
                elif flag == "站界":
                    add_element("信号机", end_code, end_name, "终端站界信号")
                else:
                    add_element("信号机", end_code, end_name, "终端信号")
            for edge_code, edge_name in zip(candidate.track_codes, candidate.track_names):
                add_element("轨道电路", edge_code, edge_name, "进路路径")
            for switch_code, state in candidate.switch_requirements.items():
                add_element("道岔", switch_code, route_topo.switch_name_by_code.get(switch_code, switch_code),
                            "道岔条件", SWITCH_LABEL.get(state, str(state)))
            for evidence_time, evidence_station, track_name in evidence_occurrences:
                for edge_code, edge_name in zip(candidate.track_codes, candidate.track_names):
                    if edge_code[:9] == evidence_station and edge_name == track_name:
                        add_element("轨道电路", edge_code, track_name, "占用证据", evidence_time=iso(evidence_time))

    def split_values(value: str, separator: str) -> list[str]:
        return [item for item in str(value or "").split(separator) if item]

    def merge_unique(left: list[str], right: list[str]) -> list[str]:
        result = list(left)
        for item in right:
            if item not in result:
                result.append(item)
        return result

    def trim_evidence_at(row: dict[str, Any], end_time: datetime) -> None:
        names = split_values(row.get("occupied_sequence", ""), "→")
        times = [
            parse_time(value) for value in split_values(row.get("evidence_times", ""), ",")
        ]
        kept = [
            (name, time) for name, time in zip(names, times) if time <= end_time
        ]
        kept_names = [name for name, _ in kept]
        row["occupied_sequence"] = "→".join(kept_names)
        row["evidence_times"] = ",".join(iso(time) for _, time in kept)
        path_pairs = list(zip(
            split_values(row.get("track_circuit_codes", ""), ","),
            split_values(row.get("track_circuits", ""), "→"),
        ))
        row["evidence_track_codes"] = ",".join(dict.fromkeys(
            code for name in kept_names
            for code, path_name in path_pairs
            if path_name == name and code[:9] == row.get("station_code")
        ))
        matched = len(kept)
        row["matched_occupancy_count"] = matched
        if matched == 0:
            row["route_kind"] = "候选进路"
            row["confidence"] = "中" if int(row.get("candidate_count") or 0) == 1 else "低"
            row["notes"] = str(row.get("notes", "")) + "; 接管前无占用证据，降为候选进路"
        else:
            # 匹配率基于不含接近区段的真实候选路径计算(接近区段仅为展示并入,
            # 不计入走行匹配,以免拉低置信度)。
            logic_path = row.get("_logic_track_names") or split_values(
                row.get("track_circuits", ""), "→"
            )
            path_size = max(1, len(set(logic_path)))
            row["route_kind"] = "实际走行进路"
            row["confidence"] = "高" if matched >= 2 and matched / path_size >= 0.5 else "中"
        full_time = parse_time(row.get("route_full_open_time") or row["open_time"])
        after_time = next((time for _, time in kept if time > full_time), None)
        if after_time is None:
            fallback = (
                row.get("route_release_start_time") or row.get("route_end_time")
                or row.get("close_time") or row.get("route_full_open_time") or row["open_time"]
            )
            after_time = min(parse_time(fallback), end_time)
        row["route_after_time"] = iso(after_time)

    # Collapse the individual signal-open attempts belonging to one cascading route
    # establishment into a single canonical record.  The upstream/start signal opens
    # last and closes first; the candidate path must also physically pass the earlier
    # signal.  This is stronger than a time-only merge and avoids joining independent
    # routes which merely happen to overlap in time.
    subordinate_ids: set[str] = set()
    grouped_names: dict[str, list[str]] = defaultdict(list)
    grouped_rows: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for parent in route_rows:
        parent_time = parse_time(parent["open_time"])
        parent_close = parse_time(parent["close_time"]) if parent.get("close_time") else None
        group_signal_attempts = set(parent.get("_group_signal_attempts", []))
        if not group_signal_attempts:
            continue
        for child in route_rows:
            if child is parent or child.get("station_code") != parent.get("station_code"):
                continue
            child_key = (child.get("open_signal_code"), child.get("open_time"))
            if child_key not in group_signal_attempts:
                continue
            child_time = parse_time(child["open_time"])
            # The exact signal/open-time key already restricts this child to the
            # topology-continuous cascading batch selected for the parent.
            if child_time > parent_time:
                continue
            child_close = parse_time(child["close_time"]) if child.get("close_time") else None
            if parent_close and child_close and parent_close > child_close:
                continue
            subordinate_ids.add(child["route_id"])
            grouped_names[parent["route_id"]].append(child.get("open_signal", ""))
            grouped_rows[parent["route_id"]].append(child)

    if subordinate_ids:
        route_rows = [row for row in route_rows if row["route_id"] not in subordinate_ids]
        kept_ids = {row["route_id"] for row in route_rows}
        route_element_rows = [row for row in route_element_rows if row["route_id"] in kept_ids]
    for number, row in enumerate(route_rows, 1):
        row["route_sequence"] = number
        member_rows = [row]
        seen_member_ids = {row["route_id"]}
        for member in grouped_rows.get(row["route_id"], []):
            if member["route_id"] not in seen_member_ids:
                seen_member_ids.add(member["route_id"])
                member_rows.append(member)

        # The route-full moment is the event time at which the maximum number of
        # signals in this establishment batch are simultaneously open.  In a normal
        # cascading establishment this is the last (outermost start) signal opening.
        member_intervals = [
            (parse_time(member["open_time"]),
             parse_time(member["close_time"]) if member.get("close_time") else None)
            for member in member_rows
        ]
        event_times = sorted({opened for opened, _ in member_intervals})
        full_time = event_times[0]
        full_count = 0
        for event_time in event_times:
            active_count = sum(
                opened <= event_time and (closed is None or event_time < closed)
                for opened, closed in member_intervals
            )
            if active_count > full_count:
                full_count, full_time = active_count, event_time
        close_times = sorted(closed for _, closed in member_intervals if closed is not None)
        release_time = next((closed for closed in close_times if closed >= full_time), None)
        signal_end_time = close_times[-1] if close_times else None
        state_end_times = [
            member.get("_state_route_end_time") for member in member_rows
            if member.get("_state_route_end_time") is not None
        ]
        state_end_time = max(state_end_times) if state_end_times else None
        end_time = state_end_time if row.get("route_kind") != "实际走行进路" else None
        evidence_times = sorted(
            parse_time(value) for value in split_values(row.get("evidence_times", ""), ",")
            if value
        )
        after_time = next((value for value in evidence_times if value > full_time), None)
        if after_time is None:
            after_time = release_time or end_time or full_time

        release_boundary_observed = False

        # A shunting movement is complete after the terminal section is occupied
        # and every preceding route section has fully returned to normal. The
        # destination section itself may remain occupied and is not awaited.
        # 调车进路的"末端目的区段"应为进路路径的物理终点区段(终点信号前一段,
        # 通常是机车线/股道),而非"观测到占用的最后一个区段"。若按观测占用取末端,
        # 当目的区段在日志中无占用事件时,会把中途咽喉区段(如 12DG)误当末端,
        # 从而在它尚未出清时就提前结束进路。因此以路径物理终点来划定外方区段:
        # 结束时刻 = 除末端目的区段外,路径上所有(实际占用过的)区段出清的时刻。
        row.setdefault("_shunt_terminal_name", "")
        if (
            row.get("route_kind") == "实际走行进路"
            and row.get("_is_shunting_route")
            and row.get("_shunt_terminal_name")
        ):
            terminal_name = row.get("_shunt_terminal_name")
            path_keys = list(row.get("_shunt_path_names", []) or [])
            end_candidates: list[datetime] | None = []
            for path_key in path_keys:
                if isinstance(path_key, tuple):
                    path_station, path_name = path_key
                else:
                    path_station, path_name = (row.get("station_code", ""), str(path_key))
                if path_name == terminal_name:
                    # 末端目的区段:若在进路期间观测到占用,作为结束时刻下限;
                    # 目的区段本身不等待出清。
                    occ = next(
                        (
                            t for t, s in track_state_changes.get((path_station, path_name), [])
                            if s in (1, 2) and t >= full_time
                        ),
                        None,
                    )
                    if occ is not None:
                        end_candidates.append(occ)
                    continue
                # Continue the cycle already active at signal opening; its last
                # occupied/locked transition may precede full_time.
                state_changes = track_state_changes.get((path_station, path_name), [])
                active_index = next(
                    (idx for idx in range(len(state_changes) - 1, -1, -1)
                     if state_changes[idx][0] <= full_time), None,
                )
                if active_index is None or state_changes[active_index][1] not in (1, 2):
                    active_index = next(
                        (idx for idx, (t, value) in enumerate(state_changes)
                         if t >= full_time and value in (1, 2)), None,
                    )
                section_clear_time = next(
                    (t for t, value in state_changes[active_index + 1:]
                     if t >= full_time and value == 0), None,
                ) if active_index is not None else None
                if section_clear_time is None:
                    end_candidates = None
                    break
                end_candidates.append(section_clear_time)
            if end_candidates:
                completed_time = max(end_candidates)
                if end_time is None or completed_time > end_time:
                    end_time = completed_time
                release_boundary_observed = True
                row["notes"] = str(row.get("notes", "")) + (
                    f"; 末端目的区段={terminal_name}，外方走行区段于{iso(completed_time)}全部出清，作为进路结束"
                )

        # For a receiving route, the destination track may remain occupied after
        # the train arrives.  Route release therefore follows the last throat
        # section before that track, not the entry signal's automatic close and not
        # the eventual clearance of the destination track itself.
        entry_boundary = row.get("_entry_release_boundary_key")
        if (
            row.get("route_kind") == "实际走行进路"
            and row.get("_is_entry_route")
            and entry_boundary
        ):
            _, boundary_name = entry_boundary
            search_end = (signal_end_time or full_time) + timedelta(seconds=args.route_window)
            occupied_time = next(
                (
                    value for value in track_occupied_times.get(entry_boundary, [])
                    if full_time <= value <= search_end
                ),
                None,
            )
            normal_time = next(
                (
                    value for value in track_normal_times.get(entry_boundary, [])
                    if occupied_time is not None
                    and occupied_time < value
                ),
                None,
            )
            release_boundary_observed = normal_time is not None
            if normal_time is not None and (end_time is None or normal_time > end_time):
                end_time = normal_time
                row["notes"] = str(row.get("notes", "")) + (
                    f"; 列车进站咽喉末段={boundary_name}于{iso(normal_time)}光带消失，作为进路结束"
                )

        # A train departure remains active after the departure signal replaces.
        # A boundary route uses its final station section; a route ending at an
        # explicit signal uses the furthest section actually traversed before it.
        departure_boundary = row.get("_departure_release_boundary_key")
        if (
            row.get("route_kind") == "实际走行进路"
            and row.get("_is_departure_route")
            and departure_boundary
        ):
            _, boundary_name = departure_boundary
            search_end = (signal_end_time or full_time) + timedelta(seconds=args.route_window)
            occupied_time = next(
                (
                    value for value in track_occupied_times.get(departure_boundary, [])
                    if full_time <= value <= search_end
                ),
                None,
            )
            normal_time = next(
                (
                    value for value in track_normal_times.get(departure_boundary, [])
                    if occupied_time is not None
                    and occupied_time < value
                ),
                None,
            )
            release_boundary_observed = normal_time is not None
            if normal_time is not None and (end_time is None or normal_time > end_time):
                end_time = normal_time
                row["notes"] = str(row.get("notes", "")) + (
                    f"; 列车出站站界末段={boundary_name}于{iso(normal_time)}光带消失，作为进路结束"
                )

        # A through route combines the entry signal with an already-open
        # departure signal.  It therefore runs to the opposite station boundary
        # and ends only when that final boundary section clears.
        through_boundary = row.get("_through_release_boundary_key")
        if (
            row.get("route_kind") == "实际走行进路"
            and row.get("_is_through_route")
            and through_boundary
        ):
            _, boundary_name = through_boundary
            search_end = (signal_end_time or full_time) + timedelta(seconds=args.route_window)
            occupied_time = next(
                (
                    value for value in track_occupied_times.get(through_boundary, [])
                    if full_time <= value <= search_end
                ),
                None,
            )
            normal_time = next(
                (
                    value for value in track_normal_times.get(through_boundary, [])
                    if occupied_time is not None
                    and occupied_time < value
                ),
                None,
            )
            release_boundary_observed = normal_time is not None
            if normal_time is not None and (end_time is None or normal_time > end_time):
                end_time = normal_time
                row["notes"] = str(row.get("notes", "")) + (
                    f"; 列车通过对侧站界末段={boundary_name}于{iso(normal_time)}光带消失，作为进路结束"
                )

        # A mapped terminal can lie beyond the portion actually traversed in this
        # log (or a nominal throat boundary may have no state change).  In that
        # case, use the furthest matched occupancy section as the observed route
        # boundary instead of ending at signal replacement or waiting on an
        # untraversed map edge.
        fallback_boundary = row.get("_fallback_release_boundary_key")
        if (
            row.get("route_kind") == "实际走行进路"
            and not release_boundary_observed
            and fallback_boundary
        ):
            _, boundary_name = fallback_boundary
            search_end = (signal_end_time or full_time) + timedelta(seconds=args.route_window)
            occupied_time = next(
                (
                    value for value in track_occupied_times.get(fallback_boundary, [])
                    if full_time <= value <= search_end
                ),
                None,
            )
            normal_time = next(
                (
                    value for value in track_normal_times.get(fallback_boundary, [])
                    if occupied_time is not None
                    and occupied_time < value
                ),
                None,
            )
            if normal_time is not None and (end_time is None or normal_time > end_time):
                end_time = normal_time
                row["notes"] = str(row.get("notes", "")) + (
                    f"; 最远走行证据区段={boundary_name}于{iso(normal_time)}光带消失，作为进路结束"
                )

        if end_time is None:
            end_time = state_end_time or signal_end_time

        state_start_times = [
            member.get("_state_route_start_time") for member in member_rows
            if member.get("_state_route_start_time") is not None
        ]
        route_set_start_time = min(
            state_start_times or [opened for opened, _ in member_intervals]
        )
        row["route_set_start_time"] = iso(route_set_start_time)
        row["route_before_time"] = iso(full_time - timedelta(milliseconds=1))
        row["route_full_open_time"] = iso(full_time)
        row["route_after_time"] = iso(after_time)
        row["route_release_start_time"] = iso(release_time)
        row["route_end_time"] = iso(end_time)
        row["route_group_signal_count"] = len(member_rows)
        row["route_full_open_signal_count"] = full_count
        row["open_time"] = iso(full_time)
        if signal_end_time is not None:
            row["close_time"] = iso(signal_end_time)

        members = [name for name in grouped_names.get(row["route_id"], []) if name]
        if members:
            row["notes"] = str(row.get("notes", "")) + "; 同批办理信号=" + "→".join(members)
        row["notes"] = str(row.get("notes", "")) + (
            f"; 进路最全时刻={iso(full_time)}({full_count}/{len(member_rows)}信号开放)"
        )

    for row in route_rows:
        chain_names = merge_unique(
            [row.get("open_signal", "")], split_values(row.get("via_signals", ""), ",")
        )
        chain_names = merge_unique(chain_names, split_values(row.get("end_signals", ""), ","))
        chain_codes = merge_unique(
            [row.get("open_signal_code", "")], split_values(row.get("via_signal_codes", ""), ",")
        )
        chain_codes = merge_unique(chain_codes, split_values(row.get("end_signal_codes", ""), ","))
        row["signal_chain"] = "→".join(x for x in chain_names if x)
        row["signal_chain_codes"] = ",".join(x for x in chain_codes if x)

    # A later shunting route can take over a released section and end the current
    # shunting display interval. A repeated establishment of the same train signal
    # replaces only a preceding attempt which has not started moving. Once the
    # earlier train has occupied its route, the same signal can be cleared behind it
    # for a following train and must not truncate the movement already in progress.
    for row in route_rows:
        logic_names = row.get("_logic_track_names") or split_values(row.get("track_circuits", ""), "→")
        logic_codes = row.get("_logic_track_codes") or split_values(row.get("track_circuit_codes", ""), ",")
        current_track_codes = set(logic_codes)
        current_track_names = set(logic_names)
        current_start = parse_time(row.get("route_full_open_time") or row["open_time"])
        current_end_text = row.get("route_end_time") or row.get("close_time")
        current_end = parse_time(current_end_text) if current_end_text else None
        if not (current_track_codes or current_track_names) or current_end is None:
            continue

        takeovers: list[tuple[datetime, dict[str, Any], list[str]]] = []
        for later in route_rows:
            if later is row or later.get("station_code", "")[:7] != row.get("station_code", "")[:7]:
                continue
            same_start_signal = (
                later.get("open_signal_code")
                and later.get("open_signal_code") == row.get("open_signal_code")
            )
            if row.get("route_mode") != "调车" and not same_start_signal:
                continue
            later_start = parse_time(later.get("route_full_open_time") or later["open_time"])
            if not later_route_can_take_over(row, later_start, same_start_signal):
                continue
            if not current_start < later_start < current_end:
                continue
            later_logic_names = later.get("_logic_track_names") or split_values(
                later.get("track_circuits", ""), "→"
            )
            later_logic_codes = later.get("_logic_track_codes") or split_values(
                later.get("track_circuit_codes", ""), ","
            )
            shared_names = sorted(current_track_names & set(later_logic_names))
            shared_codes = sorted(current_track_codes & set(later_logic_codes))
            shared_elements = shared_names or shared_codes
            if shared_elements:
                takeovers.append((later_start, later, shared_elements))
        if not takeovers:
            continue

        takeover_time, takeover_route, shared_elements = min(takeovers, key=lambda item: item[0])
        row["route_end_time"] = iso(takeover_time)
        trim_evidence_at(row, takeover_time)
        row["notes"] = re.sub(
            r"; (?:末端走行证据区段|接车进路咽喉末段|列车进站咽喉末段|发车进路站界末段|列车出站站界末段|通过进路对侧站界末段|列车通过对侧站界末段)=[^;]*?作为进路结束",
            "",
            str(row.get("notes", "")),
        )
        row["notes"] = str(row.get("notes", "")) + (
            "; 后续进路=" + str(takeover_route.get("open_signal", ""))
            + "于" + iso(takeover_time) + "开放，占用共享区段="
            + "→".join(shared_elements) + "，作为进路结束"
        )

    route_by_id = {row["route_id"]: row for row in route_rows}
    filtered_element_rows: list[dict[str, Any]] = []
    for element in route_element_rows:
        owner = route_by_id.get(element["route_id"])
        if owner is None:
            continue
        evidence_time = element.get("evidence_time", "")
        end_text = owner.get("route_end_time", "")
        if evidence_time and end_text and parse_time(evidence_time) > parse_time(end_text):
            continue
        element["route_kind"] = owner.get("route_kind", "")
        element["confidence"] = owner.get("confidence", "")
        filtered_element_rows.append(element)
    route_element_rows = filtered_element_rows

    # Keep the interlocking route records separate, but also build a complete route
    # chain for display. Two records are linkable when the first record terminates at
    # the second record's start signal and their established intervals overlap. The
    # first segment's occupancy evidence takes priority so an already-running later
    # route is not attached to a new, unsupported upstream candidate.
    for row in route_rows:
        reference_time = parse_time(row.get("route_full_open_time") or row["open_time"])
        segments = [row]
        seen_route_ids = {row["route_id"]}
        current = row
        while True:
            endpoint_codes = set(split_values(current.get("end_signal_codes", ""), ","))
            if not endpoint_codes:
                break
            current_full = parse_time(current.get("route_full_open_time") or current["open_time"])
            current_end_text = (
                current.get("route_release_start_time") or current.get("route_end_time")
                or current.get("close_time")
            )
            current_end = parse_time(current_end_text) if current_end_text else None
            choices: list[tuple[datetime, dict[str, Any]]] = []
            for child in route_rows:
                if child["route_id"] in seen_route_ids:
                    continue
                if child.get("station_code", "")[:7] != row.get("station_code", "")[:7]:
                    continue
                if child.get("open_signal_code") not in endpoint_codes:
                    continue
                if not route_signal_intervals_overlap(current, child):
                    continue
                if not route_evidence_order_is_causal(row, child):
                    continue
                child_full = parse_time(child.get("route_full_open_time") or child["open_time"])
                child_end_text = (
                    child.get("route_release_start_time") or child.get("route_end_time")
                    or child.get("close_time")
                )
                child_end = parse_time(child_end_text) if child_end_text else None
                if current_end and child_full >= current_end:
                    continue
                if child_end and current_full >= child_end:
                    continue
                choices.append((child_full, child))
            if not choices:
                break
            _, current = max(choices, key=lambda item: item[0])
            segments.append(current)
            seen_route_ids.add(current["route_id"])

        reference_time = max(
            parse_time(segment.get("route_full_open_time") or segment["open_time"])
            for segment in segments
        )

        complete_signal_names: list[str] = []
        complete_signal_codes: list[str] = []
        complete_track_names: list[str] = []
        complete_track_codes: list[str] = []
        complete_switches: list[str] = []
        complete_switch_codes: list[str] = []
        complete_evidence_codes: list[str] = []
        complete_evidence_times: list[str] = []
        for segment in segments:
            complete_signal_names = merge_unique(
                complete_signal_names, split_values(segment.get("signal_chain", ""), "→")
            )
            complete_signal_codes = merge_unique(
                complete_signal_codes, split_values(segment.get("signal_chain_codes", ""), ",")
            )
            for code, name in zip(
                split_values(segment.get("track_circuit_codes", ""), ","),
                split_values(segment.get("track_circuits", ""), "→"),
            ):
                if code not in complete_track_codes:
                    complete_track_codes.append(code)
                    complete_track_names.append(name)
            complete_switches = merge_unique(
                complete_switches, split_values(segment.get("required_switches", ""), ",")
            )
            complete_switch_codes = merge_unique(
                complete_switch_codes, split_values(segment.get("required_switch_codes", ""), ",")
            )
            complete_evidence_codes = merge_unique(
                complete_evidence_codes, split_values(segment.get("evidence_track_codes", ""), ",")
            )
            complete_evidence_times = merge_unique(
                complete_evidence_times, split_values(segment.get("evidence_times", ""), ",")
            )
        release_times = sorted(
            parse_time(segment["route_release_start_time"])
            for segment in segments if segment.get("route_release_start_time")
        )
        end_times = sorted(
            parse_time(segment["route_end_time"])
            for segment in segments if segment.get("route_end_time")
        )
        row["complete_route_ids"] = ",".join(segment["route_id"] for segment in segments)
        row["complete_route_segment_count"] = len(segments)
        row["complete_signal_chain"] = "→".join(complete_signal_names)
        row["complete_signal_chain_codes"] = ",".join(complete_signal_codes)
        row["complete_track_circuits"] = "→".join(complete_track_names)
        row["complete_track_circuit_codes"] = ",".join(complete_track_codes)
        row["complete_required_switches"] = ",".join(complete_switches)
        row["complete_required_switch_codes"] = ",".join(complete_switch_codes)
        row["complete_evidence_track_codes"] = ",".join(complete_evidence_codes)
        row["complete_evidence_times"] = ",".join(complete_evidence_times)
        row["complete_end_signals"] = segments[-1].get("end_signals", "")
        row["complete_end_signal_codes"] = segments[-1].get("end_signal_codes", "")
        row["complete_end_reason"] = segments[-1].get("end_reason", "")
        row["complete_route_set_start_time"] = min(
            segment.get("route_set_start_time") or segment["open_time"] for segment in segments
        )
        row["complete_route_full_open_time"] = iso(reference_time)
        row["complete_route_release_start_time"] = iso(release_times[0]) if release_times else ""
        row["complete_route_end_time"] = iso(end_times[-1]) if end_times else ""
        row["complete_route_group_signal_count"] = sum(
            int(segment.get("route_group_signal_count") or 1) for segment in segments
        )
        if len(segments) > 1:
            if (
                row.get("route_mode") == "列车进站"
                and segments[-1].get("route_mode") == "列车出站"
            ):
                row["route_mode"] = "列车通过"
            row["notes"] = str(row.get("notes", "")) + (
                "; 完整进路链=" + row["complete_signal_chain"]
                + f"({len(segments)}段基本进路)"
            )

    # A downstream basic route that is already part of a longer complete route
    # must not remain as a second, partial route in the main result. Reassign its
    # searchable elements to the complete-route root before removing the duplicate.
    complete_owner: dict[str, str] = {}
    roots_by_id = {row["route_id"]: row for row in route_rows}
    complete_roots = sorted(
        route_rows,
        key=lambda item: int(item.get("complete_route_segment_count") or 1),
        reverse=True,
    )
    for root in complete_roots:
        member_ids = split_values(root.get("complete_route_ids", ""), ",")
        for member_id in member_ids[1:]:
            complete_owner.setdefault(member_id, root["route_id"])
    if complete_owner:
        route_rows = [row for row in route_rows if row["route_id"] not in complete_owner]
        merged_element_rows: list[dict[str, Any]] = []
        seen_elements: set[tuple[str, str, str, str]] = set()
        for element in route_element_rows:
            owner_id = complete_owner.get(element["route_id"], element["route_id"])
            owner = roots_by_id.get(owner_id)
            if owner:
                element["route_id"] = owner_id
                element["open_time"] = owner.get("open_time", "")
                element["route_kind"] = owner.get("route_kind", "")
                element["confidence"] = owner.get("confidence", "")
            signature = (
                element["route_id"], element.get("element_type", ""),
                element.get("element_code", ""), element.get("role", ""),
            )
            if signature not in seen_elements:
                seen_elements.add(signature)
                merged_element_rows.append(element)
        route_element_rows = merged_element_rows
        for number, row in enumerate(route_rows, 1):
            row["route_sequence"] = number

    event_fields = ["time", "station_code", "station_name", "source_kind", "object_name", "object_code", "index",
                    "old_value", "new_value", "old_state", "new_state"]
    write_csv(output_dir / "signal_events.csv", signal_events,
              event_fields[:-4] + ["raw_old_value", "raw_new_value"] + event_fields[-4:])
    write_csv(output_dir / "switch_events.csv", switch_events, event_fields)
    write_csv(output_dir / "track_events.csv", track_events, event_fields)
    write_csv(output_dir / "frame_times.csv", frame_rows,
              ["time", "station_code", "station_name", "source_kind"])
    write_csv(output_dir / "frame_state_maps.csv", frame_state_rows,
              ["time", "station_code", "station_name", "source_kind", "signal_value_map",
               "switch_value_map", "rail_value_map", "switch_occupy_map"])
    route_fields = ["route_id", "route_sequence", "station_code", "station_name", "signal_source",
                    "open_signal_aspect", "route_mode", "open_signal",
                    "open_signal_code", "approach_track_circuits", "approach_track_circuit_codes",
                    "open_time", "close_time", "end_signals", "end_signal_codes", "end_flags",
                    "end_reason",
                    "route_set_start_time", "route_before_time", "route_full_open_time", "route_after_time",
                    "route_release_start_time", "route_end_time", "route_group_signal_count",
                    "route_full_open_signal_count",
                    "via_signals", "via_signal_codes",
                    "signal_chain", "signal_chain_codes",
                    "complete_route_ids", "complete_route_segment_count",
                    "complete_signal_chain", "complete_signal_chain_codes",
                    "complete_track_circuits", "complete_track_circuit_codes",
                    "complete_required_switches", "complete_required_switch_codes",
                    "complete_evidence_track_codes", "complete_evidence_times",
                    "complete_end_signals", "complete_end_signal_codes",
                    "complete_end_reason",
                    "complete_route_set_start_time", "complete_route_full_open_time",
                    "complete_route_release_start_time", "complete_route_end_time",
                    "complete_route_group_signal_count",
                    "track_circuits", "track_circuit_codes", "required_switches", "required_switch_codes",
                    "occupied_sequence", "evidence_track_codes", "evidence_times",
                    "matched_occupancy_count", "candidate_count", "route_kind", "confidence", "notes"]
    write_csv(output_dir / "route_events.csv", route_rows, route_fields)
    write_csv(output_dir / "route_element_index.csv", route_element_rows,
              ["route_id", "station_code", "station_name", "open_time", "route_kind", "confidence",
               "element_type", "element_code", "element_name", "role", "required_state", "evidence_time"])
    write_csv(output_dir / "anomalies.csv", anomalies, ["time", "station_code", "category", "object_name", "detail"])
    (output_dir / "mapping_report.json").write_text(json.dumps(mapping_report, ensure_ascii=False, indent=2), encoding="utf-8")
    # A reused output directory must not show a previous station's Digit audit.
    from map_digit_relation import ELEMENT_MAPPING_FIELDS
    write_csv(output_dir / "element_mapping.csv", [], ELEMENT_MAPPING_FIELDS)
    # 可作为 --code-map-json 的离线输入；不包含连接信息或密码。
    code_map_cache = {station: {str(k): v for k, v in data.items()} for station, data in code_maps.items()}
    (output_dir / "code_map_cache.json").write_text(
        json.dumps(code_map_cache, ensure_ascii=False, indent=2), encoding="utf-8"
    )
    summary = {
        "generated_at": iso(datetime.now()),
        "log": str(log_paths[0].resolve()) if len(log_paths) == 1 else " | ".join(str(x.resolve()) for x in log_paths),
        "logs": [str(path.resolve()) for path in log_paths], "map": str(map_path.resolve()),
        "input_logs": [str(path.resolve()) for path in input_log_paths],
        "filtered_logs": filtered_log_counts,
        "station_prefix": station_prefix, "code_map_source": code_map_source, "stations": {},
        "definitions": {
            "log_compatibility": "支持 replayYDSignal 十六进制帧及 signal-forward-server TDCS update cache 完整状态快照，可混合按时间拼接",
            "tdcs_signal_normalization": "原始值1=红灯/关闭、2=绿灯/开放、3=白灯/开放、4=蓝灯/关闭；归一化状态为1/4→关闭4、2/3→开放3",
            "route_kind": "实际走行进路=候选路径获得后续轨道占用序列支持；候选进路=只有开放信号与拓扑/道岔条件支持",
            "route_mode": "调车进路=调车信号机(function_type==5)办理，或列调兼用信号(attach==1)以调车白灯(3)开放；列车进站=进站信号机(function_type==1)开放且进路终止于站内；列车出站=站内列车信号机(function_type==2/3，含列调兼用)以列车灯色开放且终点延伸站外；列车通过=进站信号机(function_type==1)开放且终点延伸站外；进站基本进路与出站基本进路连续合并后判为列车通过",
            "route_grouping": "同批信号必须拓扑连续、在始端开放时仍开放，并绑定具体信号开放事件；每批仅保留最外侧始端的主进路记录",
            "route_start_rule": "优先以候选路径各轨道电路进入同一锁闭周期的最早状态变化作为进路开始；同一始端信号在锁闭未解除时重新开放，以本次重新开放作为新尝试开始；路径状态不完整时回退到信号开放时刻",
            "track_boundary_rule": "开放信号前方进路的首段和末段允许占用，不因首末段红光带否定开放信号或截断进路",
            "route_end_rule": "优先在信号开放时所属的路径锁闭周期内匹配占用，不受候选时间窗限制；无走行证据时以路径锁闭全部解除作为中止；仅在路径状态不完整时以信号关闭及配置时间窗兜底。调车进路在末端走行证据区段占用且此前外方进路区段全部出清时结束，不等待末端目的区段自身出清；列车进站以目的股道前最后一个咽喉区段出清为结束，列车出站到站界时以站界末段出清为结束、到明确终点信号时以终点前最远走行区段出清为结束，列车通过以对侧站界末段出清为结束；调车进路允许由后续共享区段进路提前接管，同一列车始端在尚无占用证据时重新建立可替代前次尝试，已有走行证据后不得被后方新进路截断",
            "cross_yard_topology_rule": "跨越起始场后的中间场继续进入另一场时，中间场必须存在日志记录的开放信号；无开放信号时停止拓扑扩展，不以轨道和道岔条件单独跨场推断。",
            "anomaly_rules": "信号在5秒内完成关闭→开放→关闭或开放→关闭→开放三次有效状态变化时，分别记录为‘信号5秒内连续开关（关开关）’和‘信号5秒内连续开关（开关开）’，详情列出三次时刻；初始值0及无法映射至地图信号编码的码位不产生未知信号值告警。",
            "limitation": "日志未提供按钮命令和原始进路号；分批使用信号生命周期、拓扑及道岔状态推断，轨道占用用于走行验证；replayYDSignal帧CRC仅保留未校验，TDCS使用服务端已解析的完整状态快照。",
        },
        "totals": {"frames": len(frame_rows), "signal_events": len(signal_events), "switch_events": len(switch_events),
                   "track_events": len(track_events), "routes": len(route_rows),
                   "route_elements": len(route_element_rows), "anomalies": len(anomalies),
                   "duplicate_input_frames": duplicate_input_frames},
    }
    for station in station_codes:
        routes = [x for x in route_rows if x["station_code"] == station]
        summary["stations"][station] = {
            "station_name": topologies[station].station_name, "first_time": iso(first_time.get(station)),
            "last_time": iso(last_time.get(station)), "frames": frame_count[station],
            "source_frames": dict(source_frame_count[station]),
            "unique_snapshots": len(unique_frames[station]), "routes": len(routes),
            "actual_routes": sum(x["route_kind"] == "实际走行进路" for x in routes),
            "candidate_routes": sum(x["route_kind"] == "候选进路" for x in routes),
            "unresolved_routes": sum(x["route_kind"] == "未解析" for x in routes),
        }
    (output_dir / "summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
    return summary


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="从信号日志、码位表和 .map 拓扑提取进路及设备状态事件")
    parser.add_argument("--log", action="append",
                        help="signal-data-service/TDCS signal-forward-server 日志；可重复提供并按时间拼接")
    map_group = parser.add_mutually_exclusive_group(required=True)
    map_group.add_argument("--map", help="SQLite 格式的 .map 数据平面图路径（兼容旧用法）")
    map_group.add_argument("--map-dir", help="地图文件夹；结合7位站码自动查找 <站码>.map")
    parser.add_argument("--station-code", action="append",
                        help="推荐输入一个7位站码并分析整站；仍兼容重复输入9位场码")
    parser.add_argument("--output-dir", default="signal_route_output", help="输出目录")
    parser.add_argument(
        "--mapcode-dir",
        default="mapcode",
        help="Digit要素映射输出的 code<7位站码>.json 目录，默认 ./mapcode",
    )
    parser.add_argument("--encoding", default="utf-8", help="日志编码，默认 utf-8")
    parser.add_argument("--signal-source", choices=("auto", "yd", "tdcs", "whole_pack_hex", "record"), default="auto",
                        help="仅解析所选信号来源，默认 auto 兼容自动识别；接口模式使用接口快照")
    parser.add_argument("--filter-station-logs", action="store_true",
                        help="按7位站码预筛选日志后再分析，筛选文件写入输出目录")
    parser.add_argument("--code-map-json", help="离线码位 JSON；提供后不连接 PostgreSQL")
    parser.add_argument("--raw-signal-full-only", action="store_true",
                        help="原始报文回放仅使用全量包，两次全量之间保持上次状态")
    parser.add_argument("--raw-signal-config",
                        help="互通 whole_pack_hex / Record 全量模式的站场配置 JSON（含 codeMapData）或 Digit INI")
    parser.add_argument("--pg-host", default="10.0.1.187")
    parser.add_argument("--pg-port", type=int, default=5432)
    parser.add_argument("--pg-db", default="teee_signal_dc")
    parser.add_argument("--pg-user", default="postgres")
    parser.add_argument("--pg-password", help="不建议直接写命令行，优先使用 SIGNAL_PG_PASSWORD")
    parser.add_argument("--pg-schema", default="public")
    parser.add_argument("--pg-table", default="t_signal_code_map")
    parser.add_argument("--pg-tdcs-table", default="t_tdcs_signal_code_map")
    parser.add_argument("--pg-timeout", type=float, default=10.0)
    parser.add_argument("--route-window", type=float, default=300.0,
                        help="路径锁闭状态不完整时，占用匹配时间窗的兜底秒数")
    parser.add_argument("--max-route-depth", type=int, default=128, help="拓扑搜索最大轨道电路段数")
    parser.add_argument("--max-candidates", type=int, default=500, help="每次开放最多搜索候选数")
    parser.add_argument("--signal-open-timeout", type=float, default=300.0)
    parser.add_argument("--switch-transition-timeout", type=float, default=10.0)
    parser.add_argument("--track-occupied-timeout", type=float, default=600.0)
    parser.add_argument("--signal-api-url", help="信号回放接口基地址，例如 http://10.0.1.138:9002")
    parser.add_argument("--signal-api-start-ts", type=int, help="信号回放开始 Unix 秒")
    parser.add_argument("--signal-api-end-ts", type=int, help="信号回放结束 Unix 秒")
    parser.add_argument("--signal-api-timeout", type=float, default=30.0)
    return parser


def main() -> int:
    args = build_parser().parse_args()
    try:
        digit_mapping = bool(args.raw_signal_config and Path(args.raw_signal_config).suffix.lower() == ".ini")
        if not args.signal_api_url and not args.log and not digit_mapping:
            raise ValueError("请提供 --log，或使用 --signal-api-url 接口模式")
        if bool(args.signal_api_url) != bool(args.signal_api_start_ts and args.signal_api_end_ts):
            raise ValueError("信号回放接口模式必须同时提供接口地址、开始和结束时间")
        if args.map_dir:
            if not args.station_code or len(args.station_code) != 1:
                raise ValueError("使用 --map-dir 时必须提供一个7位 --station-code")
            args.map = str(resolve_map_path(args.map_dir, args.station_code[0]))
        summary = analyze(args)
    except (OSError, sqlite3.Error, PgError, ValueError, json.JSONDecodeError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
