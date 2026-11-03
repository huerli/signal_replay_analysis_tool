"""Read full switch Record bitmaps logged without their CL01 envelope."""

from datetime import datetime
import re
from zoneinfo import ZoneInfo


RECORD_MARKER = "收到监测互联互通全量数据包:"
RECORD_RE = re.compile(
    r"收到监测互联互通全量数据包:\s*(?P<source>[A-Za-z0-9]+)\s*,\s*"
    r"time:\s*(?P<epoch>\d+)\s*,\s*hex:\s*(?P<hex>.*?)\s*$"
)
RECORD_HEX_RE = re.compile(r"[0-9a-fA-F]{2}(?:\s+[0-9a-fA-F]{2})*")


def is_record_log(line: str) -> bool:
    """Ignore the search export's query heading, which repeats the marker."""
    return RECORD_MARKER in line and not line.lstrip().startswith("搜索内容")


def decode_record_log(line: str) -> dict:
    """Keep every Record byte; neither a header nor a trailer is present.

    The physical bit capacity is known, but the protocol's declared switch
    count and integrity number were omitted by the producer and remain unknown.
    """
    match = RECORD_RE.search(line)
    if not match:
        raise ValueError("Record全量日志需包含站码、time秒时间戳及hex位图")
    hex_text = match.group("hex")
    if not RECORD_HEX_RE.fullmatch(hex_text):
        raise ValueError("Record位图必须是非空、空格分隔的完整十六进制字节")
    epoch = int(match.group("epoch"))
    try:
        datetime.fromtimestamp(epoch, ZoneInfo("Asia/Shanghai"))
    except (ValueError, OverflowError, OSError) as error:
        raise ValueError("Record报文time时间戳无效") from error
    payload = bytes.fromhex(hex_text)
    return {
        "kind": "full", "count": len(payload) * 8,
        "declaredCount": None, "countSource": "record_bytes",
        "epoch": epoch, "sequence": None,
        "sourceCode": match.group("source"), "targetCode": "",
        "payload": payload, "changes": [], "paddingBytes": 0,
        "sourceFormat": "record",
    }
