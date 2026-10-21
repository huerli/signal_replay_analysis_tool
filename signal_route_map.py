#!/usr/bin/env python3
"""Qt 站场平面图：读取 .map 中的 WKB 几何并高亮进路。"""

from __future__ import annotations

import csv
import bisect
import json
import math
import sqlite3
import struct
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Optional

from PySide6.QtCore import QPointF, QRectF, Qt, QTimer, Signal
from PySide6.QtGui import QColor, QFont, QPainter, QPainterPath, QPen, QBrush, QTransform, QLinearGradient
from PySide6.QtWidgets import (
    QFrame, QGraphicsEllipseItem, QGraphicsItem, QGraphicsPathItem,
    QGraphicsScene, QGraphicsSimpleTextItem, QGraphicsView, QHBoxLayout,
    QLabel, QMessageBox, QPushButton, QSizePolicy, QSplitter, QTextBrowser,
    QSlider, QVBoxLayout, QWidget,
)


from raw_signal_decode import SIGNAL_ASPECT_LABELS, SIGNAL_ASPECT_COLORS

SIGNAL_MAX_SCALE = 0.30
SIGNAL_FIT_SCALE = 0.12
MAP_BASE_COLOR = "#5578b6"
TRACK_BASE_COLOR = "#85a0d9"
DEFAULT_MAP_TEXT_SIZE = 8.0
DEFAULT_DETAIL_LABEL_ZOOM_THRESHOLD = 1500.0
ROUTE_PLAYBACK_INTERVAL_MS = 800
STATION_SIGNAL_PLAYBACK_INTERVAL_MS = 800
MOUSE_WHEEL_ZOOM_STEP = 1.18
MAX_TRACKPAD_DELTA_PER_EVENT = 60.0
SIGNAL_DETAIL_PANEL_WIDTH = 330
SWITCH_INDICATOR_LENGTH = 7.0
SWITCH_INDICATOR_WIDTH = 2.8
SWITCH_INDICATOR_MIN_SCALE = 0.3
SWITCH_INDICATOR_FULL_SIZE_ZOOM = 1200.0


def wheel_zoom_factor(pixel_delta_y: int, angle_delta_y: int) -> float | None:
    """将触控板像素滚动或鼠标滚轮刻度转换为连续缩放倍率。"""
    if pixel_delta_y:
        delta = max(
            -MAX_TRACKPAD_DELTA_PER_EVENT,
            min(MAX_TRACKPAD_DELTA_PER_EVENT, float(pixel_delta_y)),
        )
        return MOUSE_WHEEL_ZOOM_STEP ** (delta / 120.0)
    if angle_delta_y:
        steps = max(-3.0, min(3.0, float(angle_delta_y) / 120.0))
        return MOUSE_WHEEL_ZOOM_STEP ** steps
    return None


def graph_label_point_size(base_size: float, category: int) -> float:
    if category == 50:
        return base_size + 3.0
    if category == 96:
        return base_size + 1.0
    return base_size


def detail_labels_visible(zoom_percent: float, threshold_percent: float) -> bool:
    return zoom_percent >= threshold_percent


def signal_icon_scale(zoom_percent: float) -> float:
    """Grow more slowly than track spacing and cap the 66x64 signal canvas."""
    return min(SIGNAL_MAX_SCALE, SIGNAL_FIT_SCALE * math.sqrt(max(0.0, zoom_percent) / 100.0))


def switch_indicator_scale(zoom_percent: float) -> float:
    if zoom_percent <= 0:
        return 1.0
    return max(
        SWITCH_INDICATOR_MIN_SCALE,
        min(1.0, zoom_percent / SWITCH_INDICATOR_FULL_SIZE_ZOOM),
    )


@dataclass
class MapFeature:
    feature_type: str
    code: str
    name: str
    parts: list[list[tuple[float, float]]]
    angle: float = 0.0
    category: int = 0
    direction: int = 0
    posi_side: int = 0
    function_type: int = 0
    install_type: int = 0
    attach: int = 0
    source_code: str = ""
    location: str = ""
    is_surveying: bool = True


def _read_wkb(data: bytes, offset: int = 0) -> tuple[list[list[tuple[float, float]]], int]:
    """读取 Point/LineString/MultiLineString；返回线段集合和结束偏移。"""
    if not data or offset + 5 > len(data):
        return [], offset
    endian = "<" if data[offset] == 1 else ">"
    geom_type = struct.unpack_from(endian + "I", data, offset + 1)[0]
    offset += 5
    base_type = geom_type & 0xFF
    dimensions = 3 if geom_type & 0x80000000 else 2
    if geom_type & 0x20000000:  # EWKB SRID
        offset += 4
    if base_type == 1:
        values = struct.unpack_from(endian + "d" * dimensions, data, offset)
        offset += 8 * dimensions
        return [[(values[0], -values[1])]], offset
    if base_type == 2:
        count = struct.unpack_from(endian + "I", data, offset)[0]
        offset += 4
        points: list[tuple[float, float]] = []
        for _ in range(count):
            values = struct.unpack_from(endian + "d" * dimensions, data, offset)
            offset += 8 * dimensions
            points.append((values[0], -values[1]))
        return [points], offset
    if base_type == 5:
        count = struct.unpack_from(endian + "I", data, offset)[0]
        offset += 4
        parts: list[list[tuple[float, float]]] = []
        for _ in range(count):
            child, offset = _read_wkb(data, offset)
            parts.extend(child)
        return parts, offset
    return [], offset


def parse_wkb(data: Optional[bytes]) -> list[list[tuple[float, float]]]:
    if not data:
        return []
    try:
        return _read_wkb(bytes(data))[0]
    except (IndexError, struct.error, ValueError):
        return []


def load_station_features(map_path: str, station_code: str) -> tuple[str, dict[str, list[MapFeature]]]:
    station_prefix = str(station_code)[:7]
    conn = sqlite3.connect(f"file:{Path(map_path).as_posix()}?mode=ro", uri=True)
    try:
        station = conn.execute(
            "SELECT name FROM t_station WHERE code LIKE ? ORDER BY CASE WHEN yard_code='00' THEN 0 ELSE 1 END,code LIMIT 1",
            (station_prefix + "%",),
        ).fetchone()
        station_name = station[0] if station else station_prefix
        result: dict[str, list[MapFeature]] = {
            x: [] for x in ("轨道", "轨道电路", "信号机", "道岔", "道岔股道", "绝缘节", "土挡", "标签")
        }
        # 兼容没有新增属性列的旧地图；只有 install_type=1 才绘制高柱。
        signal_columns = {row[1].lower() for row in conn.execute("PRAGMA table_info(t_signal_comm)")}
        install_type_sql = "COALESCE(c.install_type,0)" if "install_type" in signal_columns else "0"
        attach_sql = "COALESCE(c.attach,0)" if "attach" in signal_columns else "0"
        queries = (
            ("轨道", "SELECT c.code,COALESCE(c.name,''),g.geom,0,0,0,0,0,0 FROM t_track_graph g "
                   "JOIN t_track_comm c ON c.code=g.code WHERE c.stcode=?"),
            ("轨道电路", "SELECT c.code,COALESCE(c.name,''),g.geom,0,0,0,0,0,0 FROM t_track_circuit_graph g "
                       "JOIN t_track_circuit_comm c ON c.code=g.code WHERE c.stcode=?"),
            ("信号机", "SELECT c.code,COALESCE(c.name,''),g.geom,COALESCE(g.angle,0),"
                    "COALESCE(c.direction,0),COALESCE(c.posi_side,0),COALESCE(c.function_type,0),"
                    f"{install_type_sql},{attach_sql} "
                    "FROM t_signal_graph g "
                    "JOIN t_signal_comm c ON c.code=g.code WHERE c.stcode=?"),
            ("道岔", "SELECT c.code,COALESCE(c.name,''),g.geom,0,0,0,0,0,0 FROM t_switch_graph g "
                   "JOIN t_switch_comm c ON c.code=g.code WHERE c.stcode=?"),
            ("绝缘节", "SELECT c.code,COALESCE(c.name,''),g.geom,0,0,0,0,0,0 FROM t_insulation_graph g "
                    "JOIN t_insulation_comm c ON c.code=g.code WHERE c.stcode=?"),
        )
        for feature_type, query in queries:
            for code, name, geom, angle, direction, posi_side, function_type, install_type, attach in conn.execute(
                query.replace("c.stcode=?", "c.stcode LIKE ?"), (station_prefix + "%",)
            ):
                parts = parse_wkb(geom)
                if parts:
                    result[feature_type].append(MapFeature(
                        feature_type, str(code), str(name), parts, float(angle or 0), 0,
                        int(direction or 0), int(posi_side or 0), int(function_type or 0),
                        int(install_type or 0), int(attach or 0)
                    ))
        tables = {row[0] for row in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        if "t_track_geom" in tables:
            surveyed = {str(row[0]) for row in conn.execute("SELECT code FROM t_track_geom")}
            for feature in result["轨道"]:
                feature.is_surveying = feature.code in surveyed
        if "t_switch_loc" in tables:
            for identity, source_code, location, geom in conn.execute(
                "SELECT id,s_code,location,geom FROM t_switch_loc WHERE stcode LIKE ?",
                (station_prefix + "%",),
            ):
                parts = parse_wkb(geom)
                if parts:
                    result["道岔股道"].append(MapFeature(
                        "道岔股道", str(identity), "", parts,
                        source_code=str(source_code), location=str(location),
                    ))
        if "t_bumper_graph" in tables and "t_bumper_comm" in tables:
            for code, name, angle, geom in conn.execute(
                "SELECT c.code,COALESCE(c.name,''),COALESCE(g.angle,0),g.geom "
                "FROM t_bumper_graph g JOIN t_bumper_comm c ON c.code=g.code "
                "WHERE c.stcode LIKE ?", (station_prefix + "%",),
            ):
                parts = parse_wkb(geom)
                if parts:
                    result["土挡"].append(MapFeature("土挡", str(code), name, parts, float(angle)))
        insulation_categories = dict(conn.execute("SELECT code,category FROM t_insulation_comm"))
        for feature in result["绝缘节"]:
            feature.category = int(insulation_categories.get(feature.code) or 0)
        for name, stcode, category, lblcode, code, angle, geom in conn.execute(
            "SELECT COALESCE(name,''),stcode,category,lblcode,code,COALESCE(angle,0),geom "
            "FROM t_label_graph WHERE stcode LIKE ? AND category != 2",
            (station_prefix + "%",),
        ):
            parts = parse_wkb(geom)
            if not parts:
                continue
            linked_type = "道岔" if category == 2 else "信号机" if category == 3 else "标注"
            linked_code = str(lblcode or code or "")
            result["标签"].append(
                MapFeature(linked_type, linked_code, str(name), parts, float(angle or 0), int(category or 0))
            )
        return station_name, result
    finally:
        conn.close()


def _path(parts: list[list[tuple[float, float]]]) -> QPainterPath:
    path = QPainterPath()
    for points in parts:
        if not points:
            continue
        path.moveTo(*points[0])
        for point in points[1:]:
            path.lineTo(*point)
    return path


def _feature_rect(feature: MapFeature) -> QRectF:
    points = [point for part in feature.parts for point in part]
    if not points:
        return QRectF()
    xs, ys = [p[0] for p in points], [p[1] for p in points]
    return QRectF(min(xs), min(ys), max(xs) - min(xs), max(ys) - min(ys))


def feature_focus_rect(
    scene_rect: QRectF, feature_rect: QRectF, anchor: QPointF, viewport_aspect: float
) -> QRectF:
    """为单个异常要素保留足够的周边站场上下文。"""
    scene_width = max(scene_rect.width(), 0.0001)
    scene_height = max(scene_rect.height(), 0.0001)
    width = max(feature_rect.width() * 1.8, scene_width * 0.08)
    height = max(feature_rect.height() * 1.8, scene_height * 0.12)
    aspect = max(float(viewport_aspect), 0.1)
    if width / height < aspect:
        width = height * aspect
    else:
        height = width / aspect
    center = feature_rect.center() if not feature_rect.isNull() else anchor
    return QRectF(center.x() - width / 2, center.y() - height / 2, width, height)


def _pen(color: str, width: float, style: Qt.PenStyle = Qt.PenStyle.SolidLine) -> QPen:
    pen = QPen(QColor(color), width, style, Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin)
    pen.setCosmetic(True)
    return pen


def prepare_frame_state_maps(
    path: str | Path, feature_by_code: dict[str, MapFeature],
) -> tuple[dict[str, dict[str, dict[str, dict[str, int]]]], set[str]]:
    """Parse and compose raw snapshots without accessing Qt widgets."""
    frame_state_maps_by_station: dict[str, dict[str, dict[str, dict[str, int]]]] = {}
    no_white_band_station_codes: set[str] = set()
    state_path = Path(path)
    if not state_path.exists():
        return frame_state_maps_by_station, no_white_band_station_codes
    raw_rows: list[tuple[str, str, dict[str, dict[str, int]], bool]] = []
    with state_path.open("r", encoding="utf-8-sig", newline="") as fh:
        for row in csv.DictReader(fh):
            station = str(row.get("station_code", "")).strip()
            station_name = str(row.get("station_name", "")).strip()
            time_text = str(row.get("time", "")).strip()
            if not station or not time_text:
                continue
            if "机务段" in station_name and row.get("source_kind") != "raw_interop":
                no_white_band_station_codes.add(station)
            parsed: dict[str, dict[str, int]] = {}
            for key in ("signal_value_map", "switch_value_map", "rail_value_map", "switch_occupy_map"):
                try:
                    value = json.loads(row.get(key, "{}") or "{}")
                except (TypeError, ValueError, json.JSONDecodeError):
                    value = {}
                if not isinstance(value, dict):
                    value = {}
                parsed[key] = {
                    str(name): int(raw_value) for name, raw_value in value.items()
                    if str(raw_value).lstrip("-").isdigit()
                }
            raw_rows.append((time_text, station, parsed, row.get("source_kind") == "raw_interop"))

    feature_types = {
        "signal_value_map": "信号机",
        "switch_value_map": "道岔",
        "rail_value_map": "轨道电路",
        "switch_occupy_map": "道岔",
    }
    codes_by_station_type_name: dict[tuple[str, str, str], list[str]] = {}
    for code, feature in feature_by_code.items():
        codes_by_station_type_name.setdefault(
            (code[:9], feature.feature_type, feature.name), []
        ).append(code)

    raw_codes_by_name: dict[tuple[str, str, str], list[str]] = {}
    for code, feature in feature_by_code.items():
        raw_codes_by_name.setdefault(
            (code[:7], feature.feature_type, feature.name), []
        ).append(code)

    # A whole map can contain several yards sharing the same seven-digit station
    # prefix.  Each API record is a yard snapshot.  Carry the latest snapshot of
    # every yard forward and merge records at the same timestamp instead of letting
    # the final CSV row overwrite all earlier yards.
    composite_by_prefix: dict[str, dict[str, dict[str, int]]] = {}
    for time_text, station, parsed, raw_interop in sorted(raw_rows, key=lambda item: (item[0], item[1])):
        prefix = station[:7]
        composite = composite_by_prefix.setdefault(
            prefix, {key: {} for key in feature_types}
        )
        for key, feature_type in feature_types.items():
            current = composite[key]
            current_keys = [
                identity for identity in current
                if identity.startswith(station) or identity.startswith(station + "|")
            ]
            for identity in current_keys:
                current.pop(identity, None)
            for name, value in parsed.get(key, {}).items():
                codes = codes_by_station_type_name.get((station, feature_type, name), [])
                # Digit replay historically writes a synthetic station ending in 00.
                # Resolve only unambiguous names within that station; API yard
                # snapshots and repeated names retain their exact yard identity.
                if not codes and raw_interop and station.endswith("00"):
                    candidates = raw_codes_by_name.get((prefix, feature_type, name), [])
                    if len(candidates) == 1:
                        codes = candidates
                if codes:
                    for code in codes:
                        current[code] = value
                else:
                    current[f"{station}|{name}"] = value
        frame_state_maps_by_station.setdefault(prefix, {})[time_text] = {
            key: dict(values) for key, values in composite.items()
        }
    return frame_state_maps_by_station, no_white_band_station_codes


class MapGraphicsView(QGraphicsView):
    viewScaled = Signal()

    def __init__(self, parent: QWidget | None = None):
        super().__init__(parent)
        self.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        self.setRenderHint(QPainter.RenderHint.TextAntialiasing, True)
        self.setDragMode(QGraphicsView.DragMode.ScrollHandDrag)
        self.setTransformationAnchor(QGraphicsView.ViewportAnchor.AnchorUnderMouse)
        self.setResizeAnchor(QGraphicsView.ViewportAnchor.AnchorViewCenter)
        self.setBackgroundBrush(QColor("#000000"))
        self.setFrameShape(QFrame.Shape.NoFrame)
        self.setViewportUpdateMode(QGraphicsView.ViewportUpdateMode.BoundingRectViewportUpdate)

    def _scale_around_viewport_point(self, viewport_point: QPointF, factor: float) -> None:
        """Scale while keeping the scene coordinate beneath the pointer stationary."""
        point = viewport_point.toPoint()
        scene_point_before = self.mapToScene(point)
        previous_anchor = self.transformationAnchor()
        self.setTransformationAnchor(QGraphicsView.ViewportAnchor.NoAnchor)
        self.scale(factor, factor)
        scene_point_after = self.mapToScene(point)
        correction = scene_point_after - scene_point_before
        self.translate(correction.x(), correction.y())
        self.setTransformationAnchor(previous_anchor)

    def wheelEvent(self, event) -> None:  # noqa: N802
        factor = wheel_zoom_factor(
            event.pixelDelta().y(),
            event.angleDelta().y(),
        )
        if factor is None:
            event.ignore()
            return
        current = self.transform().m11()
        target = max(0.01, min(500000.0, current * factor))
        if not math.isclose(target, current):
            bounded_factor = target / current
            self._scale_around_viewport_point(event.position(), bounded_factor)
            self.viewScaled.emit()
        event.accept()

class RouteMapPanel(QWidget):
    def __init__(self, parent: QWidget | None = None):
        super().__init__(parent)
        self.map_path = ""
        self.station_code = ""
        self.station_name = ""
        self.features: dict[str, list[MapFeature]] = {}
        self.feature_by_code: dict[str, MapFeature] = {}
        self.items_by_code: dict[str, list[QGraphicsItem]] = {}
        self.route_items: list[QGraphicsItem] = []
        self.track_circuit_base_items: list[QGraphicsItem] = []
        self.graph_labels: list[QGraphicsSimpleTextItem] = []
        self.detail_labels: list[QGraphicsSimpleTextItem] = []
        self.route_bounds = QRectF()
        self.configured_tracks_by_station: dict[str, set[str]] = {}
        self.configured_track_count = 0
        self.signal_heads_by_code: dict[str, QGraphicsEllipseItem] = {}
        self.switch_leg_vectors_by_code: dict[str, list[tuple[float, float]]] = {}
        self.signal_events_by_code: dict[str, list[tuple[str, int, int | None]]] = {}
        self.frame_state_maps_by_station: dict[str, dict[str, dict[str, int]]] = {}
        self.no_white_band_station_codes: set[str] = set()
        self.track_events_by_code: dict[str, list[tuple[str, int, int | None]]] = {}
        self.switch_events_by_code: dict[str, list[tuple[str, int, int | None]]] = {}
        self.anomaly_events_by_time: dict[str, list[dict[str, str]]] = {}
        self.track_switch_requirements_by_code: dict[str, dict[str, int]] = {}
        self.station_state_items: list[QGraphicsItem] = []
        self.frame_times_by_station: dict[str, list[str]] = {}
        self.station_change_times_cache: dict[str, list[str]] = {}
        self.station_raw_signal_times_cache: dict[str, list[str]] = {}
        self.current_frame_time = ""
        self.signal_adjacent_tracks: dict[str, set[str]] = {}
        self.current_route_row: dict[str, str] = {}
        self.route_phase = "full"
        self.route_shunting_signal_codes: set[str] = set()
        self.station_signal_frame_time = ""
        self.station_signal_mode = False
        self.station_view_scale: float | None = None
        self.map_text_size = DEFAULT_MAP_TEXT_SIZE
        self.detail_label_zoom_threshold = DEFAULT_DETAIL_LABEL_ZOOM_THRESHOLD
        self._flashing_heads = {}
        self._flash_on = True
        self._aspect_flash_timer = QTimer(self)
        self._aspect_flash_timer.setInterval(500)
        self._aspect_flash_timer.timeout.connect(self._tick_signal_flash)
        self._aspect_flash_timer.start()
        self.play_timer = QTimer(self)
        self.play_timer.setInterval(ROUTE_PLAYBACK_INTERVAL_MS)
        self.play_timer.timeout.connect(self._advance_playback)
        self.station_signal_timer = QTimer(self)
        self.station_signal_timer.setInterval(STATION_SIGNAL_PLAYBACK_INTERVAL_MS)
        self.station_signal_timer.timeout.connect(self._advance_station_signal_playback)

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 8, 0, 0)
        layout.setSpacing(8)
        toolbar = QHBoxLayout()
        self.title = QLabel("尚未载入站场平面图")
        self.title.setObjectName("sectionTitle")
        toolbar.addWidget(self.title)
        toolbar.addStretch()
        toolbar.addWidget(self._legend("#e03131", "红光带/占用"))
        toolbar.addWidget(self._legend("#9b6bdf", "YD进路（紫色）"))
        toolbar.addWidget(self._legend("#20c760", "其他信号源进路（绿色）"))
        toolbar.addWidget(self._legend("#62666b", "出清"))
        self.zoom_indicator = QLabel("缩放 --")
        self.zoom_indicator.setObjectName("muted")
        toolbar.addWidget(self.zoom_indicator)
        self.before_button = QPushButton("前一帧")
        self.full_button = QPushButton("当前帧")
        self.after_button = QPushButton("后一帧")
        self.phase_buttons = {
            "before": self.before_button, "full": self.full_button, "after": self.after_button,
        }
        for phase, button in self.phase_buttons.items():
            button.setCheckable(True)
            button.setEnabled(False)
            button.clicked.connect(lambda _checked=False, value=phase: self.navigate_route_phase(value))
            toolbar.addWidget(button)
        self.play_button = QPushButton("▶ 自动播放")
        self.play_button.setCheckable(True)
        self.play_button.setEnabled(False)
        self.play_button.setToolTip("按完整进路的状态变化自动播放，直至进路中止")
        self.play_button.clicked.connect(self.toggle_playback)
        toolbar.addWidget(self.play_button)
        self.station_signal_play_button = QPushButton("▶ 全站设备回放")
        self.station_signal_play_button.setCheckable(True)
        self.station_signal_play_button.setEnabled(False)
        self.station_signal_play_button.setToolTip(
            "显示全站信号、轨道光带和道岔，并直接跳到下一次设备变化帧"
        )
        self.station_signal_play_button.clicked.connect(self.toggle_station_signal_playback)
        toolbar.addWidget(self.station_signal_play_button)
        self.fit_route_button = QPushButton("适配进路")
        self.fit_route_button.clicked.connect(self.fit_route)
        self.fit_route_button.setEnabled(False)
        toolbar.addWidget(self.fit_route_button)
        self.fit_station_button = QPushButton("全站视图")
        self.fit_station_button.clicked.connect(self.fit_station)
        toolbar.addWidget(self.fit_station_button)
        layout.addLayout(toolbar)

        self.location_notice = QLabel()
        self.location_notice.setWordWrap(True)
        self.location_notice.setVisible(False)
        layout.addWidget(self.location_notice)

        timeline = QHBoxLayout()
        timeline.setSpacing(8)
        timeline_label = QLabel("变化时间点")
        timeline_label.setObjectName("muted")
        timeline.addWidget(timeline_label)
        self.station_signal_slider = QSlider(Qt.Orientation.Horizontal)
        self.station_signal_slider.setRange(0, 0)
        self.station_signal_slider.setEnabled(False)
        self.station_signal_slider.setTracking(True)
        self.station_signal_slider.setToolTip("拖动或使用方向键选择一个设备变化时间点")
        self.station_signal_slider.valueChanged.connect(self._seek_station_signal_frame)
        timeline.addWidget(self.station_signal_slider, 1)
        self.station_signal_slider_index = QLabel("0/0")
        self.station_signal_slider_index.setObjectName("muted")
        self.station_signal_slider_index.setMinimumWidth(58)
        self.station_signal_slider_index.setAlignment(Qt.AlignmentFlag.AlignCenter)
        timeline.addWidget(self.station_signal_slider_index)
        self.station_signal_slider_time = QLabel("尚无变化时间点")
        self.station_signal_slider_time.setObjectName("muted")
        self.station_signal_slider_time.setMinimumWidth(185)
        timeline.addWidget(self.station_signal_slider_time)

        map_splitter = QSplitter(Qt.Orientation.Horizontal)
        map_splitter.setHandleWidth(6)
        self.map_splitter = map_splitter
        self.scene = QGraphicsScene(self)
        self.view = MapGraphicsView()
        self.view.setScene(self.scene)
        self.view.viewScaled.connect(self._update_label_visibility)
        self.view.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        map_splitter.addWidget(self.view)

        self.signal_detail_panel = QFrame()
        self.signal_detail_panel.setObjectName("contentCard")
        self.signal_detail_panel.setFixedWidth(SIGNAL_DETAIL_PANEL_WIDTH)
        detail_layout = QVBoxLayout(self.signal_detail_panel)
        detail_layout.setContentsMargins(10, 10, 10, 10)
        detail_layout.setSpacing(7)
        detail_title = QLabel("信号详情")
        detail_title.setObjectName("sectionTitle")
        detail_layout.addWidget(detail_title)
        self.signal_detail_time = QLabel("等待全站回放")
        self.signal_detail_time.setObjectName("muted")
        detail_layout.addWidget(self.signal_detail_time)
        self.signal_detail_view = QTextBrowser()
        self.signal_detail_view.setOpenLinks(False)
        self.signal_detail_view.setStyleSheet(
            "QTextBrowser{font-family:Consolas,'Microsoft YaHei';font-size:12px;}"
        )
        detail_layout.addWidget(self.signal_detail_view, 1)
        map_splitter.addWidget(self.signal_detail_panel)
        map_splitter.setCollapsible(0, False)
        map_splitter.setCollapsible(1, False)
        map_splitter.setStretchFactor(0, 1)
        map_splitter.setStretchFactor(1, 0)
        map_splitter.setSizes([900, 330])
        self.signal_detail_panel.setVisible(False)
        layout.addWidget(map_splitter, 1)
        layout.addLayout(timeline)
        self.info = QLabel("选择一条进路后，地图将高亮路径、占用证据、信号和道岔条件。")
        self.info.setObjectName("muted")
        layout.addWidget(self.info)

    @staticmethod
    def _legend(color: str, text: str) -> QWidget:
        widget = QWidget()
        row = QHBoxLayout(widget)
        row.setContentsMargins(3, 0, 8, 0)
        row.setSpacing(5)
        dot = QLabel()
        dot.setFixedSize(9, 9)
        dot.setStyleSheet(f"background:{color};border-radius:4px;")
        row.addWidget(dot)
        label = QLabel(text)
        label.setObjectName("muted")
        row.addWidget(label)
        return widget

    def set_code_map_cache(self, data: dict[str, Any]) -> None:
        self.configured_tracks_by_station = {
            str(station): {str(name).strip() for name in values.get("12", []) if str(name).strip()}
            for station, values in (data or {}).items() if isinstance(values, dict)
        }

    def set_text_options(self, text_size: float, visibility_zoom_threshold: float) -> None:
        self.map_text_size = max(1.0, float(text_size))
        self.detail_label_zoom_threshold = max(1.0, float(visibility_zoom_threshold))
        for label in self.graph_labels:
            label.setFont(self._graph_label_font(int(label.data(3) or 0)))
            self._align_graph_label(label)
        self._update_label_visibility()

    def load_station(self, map_path: str, station_code: str) -> None:
        self.stop_playback()
        self.stop_station_signal_playback(exit_mode=True)
        station_prefix = str(station_code)[:7]
        self.map_path, self.station_code = map_path, station_prefix
        self._invalidate_station_time_caches()
        self.station_name, self.features = load_station_features(map_path, station_prefix)
        self.signal_adjacent_tracks = self._load_signal_adjacency(map_path, station_prefix)
        self.track_switch_requirements_by_code = self._load_track_switch_requirements(
            map_path, station_prefix
        )
        self.feature_by_code = {
            f.code: f for group_name, group in self.features.items() if group_name != "标签" for f in group
        }
        self.snapshot_name_codes_cache = {}
        self.snapshot_name_codes_features = self.feature_by_code
        self._flashing_heads = {}
        self.scene.clear()
        self.items_by_code.clear()
        self.route_items.clear()
        self.track_circuit_base_items.clear()
        self.station_state_items.clear()
        self.graph_labels.clear()
        self.detail_labels.clear()
        self.signal_heads_by_code.clear()
        self.switch_leg_vectors_by_code = self._switch_leg_vectors(
            self.features.get("道岔", []), self.features.get("轨道", [])
        )
        self.switch_paths_by_code = {}
        for feature in self.features.get("道岔股道", []):
            self.switch_paths_by_code.setdefault(feature.source_code, []).append(feature)
        self.signal_detail_panel.setVisible(False)
        self.anomaly_events_by_time = {}
        self.signal_detail_view.clear()
        self.signal_detail_time.setText("等待全站回放")
        self.route_bounds = QRectF()
        self.title.setText(f"{self.station_name}  ·  {station_prefix}（整站）")

        all_points = [point for group in self.features.values() for feature in group
                      for part in feature.parts for point in part]
        if all_points:
            xs, ys = [p[0] for p in all_points], [p[1] for p in all_points]
            bounds = QRectF(min(xs), min(ys), max(xs) - min(xs), max(ys) - min(ys))
            pad = max(bounds.width(), bounds.height(), 0.001) * 0.04
            self.scene.setSceneRect(bounds.adjusted(-pad, -pad, pad, pad))

        for feature in self.features.get("轨道", []):
            pen = _pen(TRACK_BASE_COLOR if feature.is_surveying else "#cccccc", 2.0)
            if not feature.is_surveying:
                pen.setDashPattern([2, 2])
            item = self.scene.addPath(_path(feature.parts), pen)
            self._tag(item, feature)
            item.setZValue(0)
        self.configured_track_count = 0
        for feature in self.features.get("轨道电路", []):
            configured_names = self.configured_tracks_by_station.get(feature.code[:9], set())
            if feature.name not in configured_names:
                continue
            item = self.scene.addPath(_path(feature.parts), _pen(TRACK_BASE_COLOR, 2.0))
            self._tag(item, feature)
            item.setZValue(0.7)
            self.track_circuit_base_items.append(item)
            self.configured_track_count += 1
        for feature in self.features.get("绝缘节", []):
            if feature.category != 2:
                self._add_point(feature, "#ffbb00", 0.5, 1, filled=False)
        # 道岔状态在回放时沿实际开通股道绘制，不再叠加固定菱形点。
        for feature in self.features.get("道岔股道", []):
            item = self.scene.addPath(_path(feature.parts), _pen("#000000", 5.0))
            item.setZValue(13)
        for feature in self.features.get("土挡", []):
            self._add_bumper(feature)
        for feature in self.features.get("信号机", []):
            self._add_signal(feature)
        self.switch_labels_by_code = {}
        for feature in self.features.get("道岔", []):
            self._add_graph_label(MapFeature("道岔", feature.code, feature.name, feature.parts, category=2))
            if self.graph_labels and self.graph_labels[-1].data(1) == feature.code:
                self.switch_labels_by_code[feature.code] = self.graph_labels[-1]
        for feature in self.features.get("标签", []):
            self._add_graph_label(feature)
        self._update_station_signal_play_button()
        self.fit_station()
        counts = "、".join(f"{name}{len(items)}" for name, items in self.features.items())
        self.info.setText(
            f"已载入：{counts}；码位股道加粗 {self.configured_track_count} 条。"
            "可滚轮缩放、按住鼠标左键拖动。"
        )

    @staticmethod
    def _load_signal_adjacency(map_path: str, station_prefix: str) -> dict[str, set[str]]:
        conn = sqlite3.connect(f"file:{Path(map_path).as_posix()}?mode=ro", uri=True)
        try:
            nodes_by_signal: dict[str, set[str]] = {}
            for node_code, up_signal, down_signal in conn.execute(
                "SELECT code,upsignal,downsignal FROM t_insulation_comm WHERE stcode LIKE ?",
                (station_prefix + "%",),
            ):
                for signal_code in (up_signal, down_signal):
                    if signal_code:
                        nodes_by_signal.setdefault(str(signal_code), set()).add(str(node_code))
            tracks_by_node: dict[str, set[str]] = {}
            for edge_code, from_code, to_code in conn.execute(
                "SELECT code,from_code,to_code FROM t_track_circuit_comm "
                "WHERE stcode LIKE ? OR substr(from_code,1,7)=? OR substr(to_code,1,7)=?",
                (station_prefix + "%", station_prefix, station_prefix),
            ):
                for node_code in (from_code, to_code):
                    if node_code:
                        tracks_by_node.setdefault(str(node_code), set()).add(str(edge_code))
            return {
                signal_code: set().union(*(tracks_by_node.get(node, set()) for node in nodes))
                for signal_code, nodes in nodes_by_signal.items()
            }
        finally:
            conn.close()

    @staticmethod
    def _switch_requirements(switches: str, positions: str) -> dict[str, int]:
        switch_codes = [value.strip() for value in str(switches or "").split(",") if value.strip()]
        position_values = [
            value.strip() for value in str(positions or "").split(",") if value.strip()
        ]
        if len(position_values) != 2 * len(switch_codes):
            return {}
        requirements: dict[str, int] = {}
        for index, switch_code in enumerate(switch_codes):
            pair = set(position_values[index * 2:index * 2 + 2])
            if pair == {"1", "2"}:
                requirements[switch_code] = 2
            elif pair == {"1", "3"}:
                requirements[switch_code] = 3
        return requirements

    @classmethod
    def _load_track_switch_requirements(
        cls, map_path: str, station_prefix: str
    ) -> dict[str, dict[str, int]]:
        conn = sqlite3.connect(f"file:{Path(map_path).as_posix()}?mode=ro", uri=True)
        try:
            return {
                str(code): cls._switch_requirements(str(switches or ""), str(positions or ""))
                for code, switches, positions in conn.execute(
                    "SELECT code,switches,positions FROM t_track_circuit_comm "
                    "WHERE stcode LIKE ? AND COALESCE(switches,'')<>''",
                    (station_prefix + "%",),
                )
            }
        finally:
            conn.close()

    def _add_graph_label(self, feature: MapFeature) -> None:
        if not feature.parts or not feature.parts[0] or not feature.name:
            return
        x, y = feature.parts[0][0]
        label = QGraphicsSimpleTextItem(feature.name)
        color = "#ffffff" if feature.category == 2 else "#ffff00"
        if feature.category not in (50, 96):
            self.detail_labels.append(label)
        label.setData(3, feature.category)
        label.setFont(self._graph_label_font(feature.category))
        label.setBrush(QColor(color))
        label.setPos(x, y)
        self._align_graph_label(label)
        # graph表中的angle用于确定图元侧向，参考平面图中的设备名称保持水平阅读。
        label.setRotation(0)
        label.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        self._tag(label, feature)
        label.setZValue(4)
        self.scene.addItem(label)
        self.graph_labels.append(label)

    @staticmethod
    def _align_graph_label(label: QGraphicsSimpleTextItem) -> None:
        category = int(label.data(3) or 0)
        bounds = label.boundingRect()
        offset_y = label.font().pointSizeF() * 0.5
        if category == 3:
            offset_x, offset_y = 0.0, offset_y
        elif category == 2:
            offset_x = -bounds.width() / 2
        else:
            offset_x, offset_y = -bounds.width() / 2, -bounds.height() + offset_y
        label.setTransform(QTransform.fromTranslate(offset_x, offset_y))

    def _graph_label_font(self, category: int) -> QFont:
        weight = (
            QFont.Weight.Bold if category in (2, 50)
            else QFont.Weight.DemiBold if category in (3, 96)
            else QFont.Weight.Normal
        )
        font = QFont("Microsoft YaHei UI")
        font.setPointSizeF(graph_label_point_size(self.map_text_size, category))
        font.setWeight(weight)
        return font

    def _add_point(self, feature: MapFeature, color: str, size_factor: float, z: float,
                   diamond: bool = False, filled: bool = False) -> QGraphicsItem:
        x, y = feature.parts[0][0]
        radius = 2.1 * size_factor
        brush = QBrush(QColor(color if filled else "#000000"))
        if diamond:
            path = QPainterPath()
            path.moveTo(0, -radius)
            path.lineTo(radius, 0)
            path.lineTo(0, radius)
            path.lineTo(-radius, 0)
            path.closeSubpath()
            item = self.scene.addPath(path, _pen(color, 1.2), brush)
        else:
            item = self.scene.addEllipse(-radius, -radius, radius * 2, radius * 2,
                                         _pen(color, 1.2), brush)
        item.setPos(x, y)
        item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        self._tag(item, feature)
        item.setZValue(z)
        return item

    @staticmethod
    def _switch_leg_vectors(
        switches: list[MapFeature], tracks: list[MapFeature]
    ) -> dict[str, list[tuple[float, float]]]:
        """Collect unit vectors of track legs connected to every switch point."""
        endpoints: dict[tuple[float, float], list[tuple[float, float]]] = {}
        for track in tracks:
            for part in track.parts:
                if len(part) < 2:
                    continue
                endpoint_pairs = ((part[0], part[1]), (part[-1], part[-2]))
                for endpoint, neighbor in endpoint_pairs:
                    dx, dy = neighbor[0] - endpoint[0], neighbor[1] - endpoint[1]
                    length = math.hypot(dx, dy)
                    if length <= 1e-9:
                        continue
                    endpoints.setdefault(
                        (round(endpoint[0], 2), round(endpoint[1], 2)), []
                    ).append((dx / length, dy / length))

        result: dict[str, list[tuple[float, float]]] = {}
        for feature in switches:
            if not feature.parts or not feature.parts[0]:
                continue
            x, y = feature.parts[0][0]
            vectors: list[tuple[float, float]] = []
            for vx, vy in endpoints.get((round(x, 2), round(y, 2)), []):
                if any(vx * old_x + vy * old_y > 0.999 for old_x, old_y in vectors):
                    continue
                vectors.append((vx, vy))
            result[feature.code] = vectors
        return result

    @staticmethod
    def _switch_state_points(
        vectors: list[tuple[float, float]], state: int,
        length: float = SWITCH_INDICATOR_LENGTH,
    ) -> list[tuple[float, float]]:
        """Return common-switch-selected points for normal/reverse indication."""
        if not vectors:
            return [(-length, 0.0), (0.0, 0.0), (length, 0.0)]
        if len(vectors) == 1:
            vx, vy = vectors[0]
            return [(0.0, 0.0), (vx * length, vy * length)]
        if len(vectors) == 2:
            return [
                (vectors[0][0] * length, vectors[0][1] * length),
                (0.0, 0.0),
                (vectors[1][0] * length, vectors[1][1] * length),
            ]

        # The most opposite pair is the straight route.  Of that pair, the leg
        # opposite the diverging branch is the common leg of the turnout.
        straight_i, straight_j = min(
            ((i, j) for i in range(len(vectors)) for j in range(i + 1, len(vectors))),
            key=lambda pair: (
                vectors[pair[0]][0] * vectors[pair[1]][0]
                + vectors[pair[0]][1] * vectors[pair[1]][1]
            ),
        )
        straight = (vectors[straight_i], vectors[straight_j])
        branch_candidates = [
            vector for index, vector in enumerate(vectors)
            if index not in (straight_i, straight_j)
        ]
        branch = max(
            branch_candidates,
            key=lambda vector: min(
                abs(vector[0] * leg[0] + vector[1] * leg[1]) for leg in straight
            ),
        )
        common = min(
            straight, key=lambda leg: leg[0] * branch[0] + leg[1] * branch[1]
        )
        normal = straight[1] if common == straight[0] else straight[0]
        selected = normal if state == 2 else branch
        return [
            (common[0] * length, common[1] * length),
            (0.0, 0.0),
            (selected[0] * length, selected[1] * length),
        ]

    def _add_switch_position(
        self, feature: MapFeature, state: int, source: str
    ) -> QGraphicsPathItem:
        color, state_name = {
            2: ("#99ff33", "定位"),
            3: ("#ffa500", "反位"),
            4: ("#000000", "转换中/四开"),
            -1: ("#808080", "未知/数据不完整"),
        }[state]
        native_paths = getattr(self, "switch_paths_by_code", {}).get(feature.code, [])
        if native_paths:
            target_location = "2" if state in (-1, 2) else "3"
            selected = [part for leg in native_paths
                        if leg.location in ("1", target_location)
                        for part in leg.parts]
            item = self.scene.addPath(_path(selected), _pen(color, 4.0))
            item.setData(4, "map_geometry")
        else:
            points = self._switch_state_points(
                self.switch_leg_vectors_by_code.get(feature.code, []),
                2 if state == -1 else state,
            )
            path = QPainterPath()
            path.moveTo(*points[0])
            for point in points[1:]:
                path.lineTo(*point)
            item = self.scene.addPath(path, _pen(color, SWITCH_INDICATOR_WIDTH))
            x, y = feature.parts[0][0]
            item.setPos(x, y)
            item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        item.setData(0, feature.feature_type)
        item.setData(1, feature.code)
        item.setData(2, feature.name)
        item.setToolTip(
            f"道岔  {feature.name}\n{feature.code}\n状态：{state_name}"
            f"\n显示时刻：{self.station_signal_frame_time or self.current_frame_time}\n依据：{source}"
        )
        item.setZValue(14)
        self._apply_switch_indicator_scale(item)
        return item

    def _current_zoom_percent(self) -> float:
        if not self.station_view_scale:
            return SWITCH_INDICATOR_FULL_SIZE_ZOOM
        return self.view.transform().m11() / self.station_view_scale * 100.0

    def _apply_switch_indicator_scale(self, item: QGraphicsItem) -> None:
        if item.data(4) == "map_geometry":
            return
        scale = switch_indicator_scale(self._current_zoom_percent())
        item.setScale(scale)
        if isinstance(item, QGraphicsPathItem):
            pen = item.pen()
            pen.setWidthF(max(0.9, SWITCH_INDICATOR_WIDTH * scale))
            item.setPen(pen)

    def _update_switch_indicator_scales(self) -> None:
        for item in (*self.station_state_items, *self.route_items):
            if item.scene() is self.scene and item.data(0) == "道岔":
                self._apply_switch_indicator_scale(item)

    @staticmethod
    def _signal_vector(feature: MapFeature) -> tuple[float, float]:
        angle = feature.angle + (270.0 if feature.posi_side == 2 else 90.0)
        radians = math.radians(angle)
        return math.cos(radians), math.sin(radians)

    @staticmethod
    def _signal_local_point(feature: MapFeature, x: float, y: float) -> tuple[float, float]:
        """Apply the reference 66x64 canvas mirror, anchor and MapLibre rotation."""
        if feature.posi_side == 2:
            x = 66.0 - x
        x -= 0.0 if feature.posi_side == 1 else 66.0
        y -= 64.0
        vx, vy = RouteMapPanel._signal_vector(feature)
        return x * vx - y * vy, x * vy + y * vx

    @staticmethod
    def _signal_head_offset(feature: MapFeature) -> tuple[float, float]:
        return RouteMapPanel._signal_local_point(feature, 46.0 if feature.install_type == 1 else 26.0, 20.0)

    def _apply_signal_scale(self, item: QGraphicsItem) -> None:
        item.setScale(signal_icon_scale(self._current_zoom_percent()))

    def _update_signal_scales(self) -> None:
        for head in self.signal_heads_by_code.values():
            mast = head.parentItem()
            if mast is not None and mast.scene() is self.scene:
                self._apply_signal_scale(mast)

    def _add_signal(self, feature: MapFeature) -> QGraphicsItem:
        x, y = feature.parts[0][0]
        path = QPainterPath()
        path.moveTo(*self._signal_local_point(feature, 4.0, 0.0))
        path.lineTo(*self._signal_local_point(feature, 4.0, 40.0))
        if feature.install_type == 1:
            path.moveTo(*self._signal_local_point(feature, 6.0, 20.0))
            path.lineTo(*self._signal_local_point(feature, 26.0, 20.0))
        pen = _pen(MAP_BASE_COLOR, 4.0)
        pen.setCosmetic(False)
        mast = self.scene.addPath(path, pen)
        mast.setPos(x, y)
        mast.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        mast.setZValue(12)
        self._tag(mast, feature)
        base_path = QPainterPath()
        base_path.moveTo(*self._signal_local_point(feature, 4.0, 40.0))
        base_path.lineTo(*self._signal_local_point(feature, 4.0, 64.0))
        base_pen = _pen(MAP_BASE_COLOR, 8.0)
        base_pen.setCosmetic(False)
        base = QGraphicsPathItem(base_path, mast)
        base.setPen(base_pen)
        radius = 18.0
        head = QGraphicsEllipseItem(-radius, -radius, radius * 2, radius * 2, mast)
        head.setPos(*self._signal_head_offset(feature))
        head.setPen(pen)
        head.setBrush(QBrush(Qt.BrushStyle.NoBrush))  # 加载默认 state=0：透明灯心。
        head.setData(0, feature.feature_type)
        head.setData(1, feature.code)
        head.setData(2, feature.name)
        head.setToolTip(f"信号机  {feature.name}\n{feature.code}\n状态：无信号")
        self.signal_heads_by_code[feature.code] = head
        self._apply_signal_scale(mast)
        return mast

    def _add_bumper(self, feature: MapFeature) -> None:
        path = QPainterPath()
        path.moveTo(0, -18)
        path.lineTo(13, -18)
        path.moveTo(2, -18)
        path.lineTo(2, 16)
        path.moveTo(0, 16)
        path.lineTo(13, 16)
        item = self.scene.addPath(path, _pen(MAP_BASE_COLOR, 4.0))
        item.setPos(*feature.parts[0][0])
        item.setRotation(feature.angle)
        item.setScale(0.5)
        item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        item.setZValue(12)
        self._tag(item, feature)

    @staticmethod
    def _signal_colors(value: int | None, raw_aspect: bool = False,
                       feature: MapFeature | None = None) -> tuple[str, str]:
        # 归一化开闭值不是灯位编码，不能直接套用原始灯色映射。
        colors = SIGNAL_ASPECT_COLORS
        if raw_aspect and value == -1:
            return "transparent", "#808080"
        color = colors.get(value) if raw_aspect else None
        if color == "#0000ff" and (feature is None or feature.attach == 1 or feature.function_type != 5):
            color = "#ff0000"
        return color or "transparent", color or MAP_BASE_COLOR

    def _tick_signal_flash(self):
        self._flash_on = not self._flash_on
        for head, brush, off_brush in self._flashing_heads.values():
            head.setBrush(brush if self._flash_on else off_brush)

    def load_signal_events(self, path: str | Path) -> None:
        self.stop_station_signal_playback(exit_mode=True)
        events: dict[str, list[tuple[str, int, int | None]]] = {}
        event_path = Path(path)
        if event_path.exists():
            with event_path.open("r", encoding="utf-8-sig", newline="") as fh:
                for row in csv.DictReader(fh):
                    code = str(row.get("object_code", "")).strip()
                    try:
                        value = int(str(row.get("new_value", "")).strip())
                    except ValueError:
                        continue
                    try:
                        old_value = int(str(row.get("old_value", "")).strip())
                    except ValueError:
                        old_value = None
                    if code:
                        events.setdefault(code, []).append((str(row.get("time", "")), value, old_value))
        self.signal_events_by_code = {
            code: sorted(values, key=lambda item: item[0]) for code, values in events.items()
        }
        self._invalidate_station_time_caches()
        self.set_signal_time(None)
        self._update_station_signal_play_button()

    def set_signal_time(self, time_text: str | None, inferred_open: set[str] | None = None,
                        inferred_closed: set[str] | None = None,
                        route_track_codes: set[str] | None = None,
                        active_signal_codes: set[str] | None = None,
                        forced_open: set[str] | None = None,
                        forced_closed: set[str] | None = None,
                        raw_signal_values: bool = False) -> None:
        inferred_open = inferred_open or set()
        inferred_closed = inferred_closed or set()
        route_track_codes = route_track_codes or set()
        forced_open = forced_open or set()
        forced_closed = forced_closed or set()
        raw_states = (
            self._station_raw_signal_states_at(self.station_code, time_text or "")
            if raw_signal_values and time_text else {}
        )
        self._flashing_heads = {}
        for code, head in self.signal_heads_by_code.items():
            if active_signal_codes is not None and code not in active_signal_codes:
                head.setBrush(QBrush(Qt.BrushStyle.NoBrush))
                pen = _pen(MAP_BASE_COLOR, 4.0)
                pen.setCosmetic(False)
                head.setPen(pen)
                feature = self.feature_by_code.get(code)
                name = feature.name if feature else ""
                head.setToolTip(f"信号机  {name}\n{code}\n未参与当前选中进路")
                continue
            state: int | None = None
            source = "无直接状态"
            state_time = ""
            events = self.signal_events_by_code.get(code, [])
            uses_raw_aspect = code in raw_states
            if not time_text:
                # 加载或退出回放时复位，不取日志最后一帧的保持值。
                fill, border = self._signal_colors(0, raw_aspect=True)
                head.setBrush(QBrush(QColor(fill)))
                pen = _pen(border, 4.0)
                pen.setCosmetic(False)
                head.setPen(pen)
                feature = self.feature_by_code.get(code)
                name = feature.name if feature else ""
                head.setToolTip(f"信号机  {name}\n{code}\n状态：无信号")
                continue
            if uses_raw_aspect:
                state = raw_states[code]
                source = f"原始信号快照 {time_text}"
            else:
                for event_time, value, _ in events:
                    if time_text and event_time > time_text:
                        break
                    state = value
                    state_time = event_time
                    source = f"日志保持值 {event_time}"
            if state is None and time_text and not uses_raw_aspect:
                # If loading starts between two updates, the next change's old_value brackets
                # the state at the requested time and is safer than a hard-coded default.
                for event_time, _, old_value in events:
                    if event_time > time_text and old_value is not None:
                        state = old_value
                        state_time = event_time
                        source = f"后续变化前值反推 {event_time}"
                        break
            if state is None and code in inferred_open:
                state, source = 3, "由连续进路前后信号推断开放"
            elif state is None and code in inferred_closed:
                state, source = 4, "由连续进路终端信号推断关闭"
            if not uses_raw_aspect and code in forced_open:
                state, source = 3, "当前进路始端，按开放信号显示"
            elif not uses_raw_aspect and code in forced_closed:
                state, source = 4, "当前进路终端，按关闭信号显示"
            # The first and last circuit of a route are allowed to be occupied while
            # the protecting signal remains open.  Do not turn an observed open aspect
            # into a synthetic closed aspect merely because an adjacent route circuit
            # is occupied; preserve the log state and show the circuit independently.
            feature = self.feature_by_code.get(code)
            shunting_override = code in self.route_shunting_signal_codes
            fill, border = self._signal_colors(state, raw_aspect=uses_raw_aspect, feature=feature)
            if uses_raw_aspect and state == 8 and feature and feature.function_type == 5:
                fill = border = "#0000ff"
            brush = QBrush(QColor(fill))
            if uses_raw_aspect and state in (6, 7, 12, 13):
                gradient = QLinearGradient(head.rect().topLeft(), head.rect().bottomRight())
                first, second = {6: ("#ffff00", "#ffff00"), 7: ("#ffff00", "#ffff00"),
                                 12: ("#99ff33", "#ffff00"), 13: ("#ff0000", "#ffffff")}[state]
                gradient.setColorAt(0, QColor(first))
                gradient.setColorAt(0.45, QColor(first))
                gradient.setColorAt(0.5, QColor("#202020"))
                gradient.setColorAt(0.55, QColor(second))
                gradient.setColorAt(1, QColor(second))
                brush = QBrush(gradient)
            head.setBrush(brush)
            if uses_raw_aspect and state in (7, 8, 9, 10, 11):
                off_brush = QBrush(QColor("transparent"))
                if state == 7:
                    off_gradient = QLinearGradient(head.rect().topLeft(), head.rect().bottomRight())
                    off_gradient.setColorAt(0, QColor("transparent"))
                    off_gradient.setColorAt(0.5, QColor("transparent"))
                    off_gradient.setColorAt(0.55, QColor("#ffff00"))
                    off_gradient.setColorAt(1, QColor("#ffff00"))
                    off_brush = QBrush(off_gradient)
                self._flashing_heads[code] = (head, brush, off_brush)
            pen = _pen(border, 4.0)
            pen.setCosmetic(False)
            head.setPen(pen)
            name = feature.name if feature else ""
            is_shunting = bool(feature and feature.function_type == 5) or shunting_override
            if uses_raw_aspect:
                label = SIGNAL_ASPECT_LABELS.get(state, "无信号")
                if state == 4 and fill == "#ff0000":
                    label = "红灯 关闭（蓝灯按地图属性转红）"
            else:
                label = {
                    3: "开放（缺少原始灯色）",
                    4: "关闭（缺少原始灯色）",
                }.get(state, "未知")
            if shunting_override and feature and feature.function_type == 2:
                signal_kind = "列调兼用信号（调车进路）"
            else:
                signal_kind = "调车信号" if is_shunting else "列车信号"
            head.setToolTip(
                f"信号机  {name}\n{code}\n类型：{signal_kind}\n状态：{label}\n依据：{source}"
            )

    def load_track_events(self, path: str | Path) -> None:
        self.stop_station_signal_playback(exit_mode=True)
        events: dict[str, list[tuple[str, int, int | None]]] = {}
        event_path = Path(path)
        if event_path.exists():
            with event_path.open("r", encoding="utf-8-sig", newline="") as fh:
                for row in csv.DictReader(fh):
                    try:
                        value = int(str(row.get("new_value", "")).strip())
                    except ValueError:
                        continue
                    try:
                        old_value = int(str(row.get("old_value", "")).strip())
                    except ValueError:
                        old_value = None
                    for code in str(row.get("object_code", "")).split(","):
                        code = code.strip()
                        if code:
                            events.setdefault(code, []).append((str(row.get("time", "")), value, old_value))
        self.track_events_by_code = {
            code: sorted(values, key=lambda item: item[0]) for code, values in events.items()
        }
        self._invalidate_station_time_caches()
        self._update_station_signal_play_button()

    def load_switch_events(self, path: str | Path) -> None:
        self.stop_station_signal_playback(exit_mode=True)
        events: dict[str, list[tuple[str, int, int | None]]] = {}
        event_path = Path(path)
        if event_path.exists():
            with event_path.open("r", encoding="utf-8-sig", newline="") as fh:
                for row in csv.DictReader(fh):
                    code = str(row.get("object_code", "")).strip()
                    try:
                        value = int(str(row.get("new_value", "")).strip())
                    except ValueError:
                        continue
                    try:
                        old_value = int(str(row.get("old_value", "")).strip())
                    except ValueError:
                        old_value = None
                    if code:
                        events.setdefault(code, []).append((str(row.get("time", "")), value, old_value))
        self.switch_events_by_code = {
            code: sorted(values, key=lambda item: item[0]) for code, values in events.items()
        }
        self._invalidate_station_time_caches()
        self._update_station_signal_play_button()

    def load_frame_times(self, path: str | Path) -> None:
        frames: dict[str, set[str]] = {}
        frame_path = Path(path)
        if frame_path.exists():
            with frame_path.open("r", encoding="utf-8-sig", newline="") as fh:
                for row in csv.DictReader(fh):
                    station_code = str(row.get("station_code", "")).strip()
                    time_text = str(row.get("time", "")).strip()
                    if station_code and time_text:
                        frames.setdefault(station_code, set()).add(time_text)
        if not frames:
            for events_by_code in (
                self.signal_events_by_code, self.track_events_by_code, self.switch_events_by_code
            ):
                for code, events in events_by_code.items():
                    for time_text, _, _ in events:
                        frames.setdefault(code[:9], set()).add(time_text)
        self.frame_times_by_station = {
            station: sorted(times) for station, times in frames.items()
        }

    @staticmethod
    def _event_state_at(
        events: list[tuple[str, int, int | None]], time_text: str
    ) -> tuple[int | None, str]:
        state: int | None = None
        source = "无直接状态"
        for event_time, value, _ in events:
            if event_time > time_text:
                break
            state, source = value, f"日志保持值 {event_time}"
        if state is None:
            for event_time, _, old_value in events:
                if event_time > time_text and old_value is not None:
                    return old_value, f"后续变化前值反推 {event_time}"
        return state, source

    def _track_state_at(self, code: str, time_text: str) -> tuple[int | None, str]:
        return self._event_state_at(self.track_events_by_code.get(code, []), time_text)

    def _switch_state_at(self, code: str, time_text: str) -> tuple[int | None, str]:
        return self._event_state_at(self.switch_events_by_code.get(code, []), time_text)

    def _closed_terminal_codes_at(self, codes: set[str], time_text: str) -> set[str]:
        return {
            code for code in codes
            if self._event_state_at(self.signal_events_by_code.get(code, []), time_text)[0] == 4
        }

    def _track_was_occupied(self, code: str, start_time: str, end_time: str) -> bool:
        return any(
            value == 1 and start_time <= event_time <= end_time
            for event_time, value, _ in self.track_events_by_code.get(code, [])
        )

    @staticmethod
    def _device_cycle_end_time(
        events: list[tuple[str, int, int | None]],
        anchor_time: str,
        active_states: set[int],
        end_state: int,
    ) -> str:
        state: int | None = None
        for event_time, value, _ in events:
            if event_time > anchor_time:
                break
            state = value
        if state is None:
            for event_time, _, old_value in events:
                if event_time > anchor_time and old_value is not None:
                    state = old_value
                    break
        if state not in active_states:
            return ""
        return next(
            (
                event_time for event_time, value, _ in events
                if event_time > anchor_time and value == end_state
            ),
            "",
        )

    def _tag(self, item: QGraphicsItem, feature: MapFeature) -> None:
        item.setData(0, feature.feature_type)
        item.setData(1, feature.code)
        item.setData(2, feature.name)
        item.setToolTip(f"{feature.feature_type}  {feature.name}\n{feature.code}")
        self.items_by_code.setdefault(feature.code, []).append(item)

    def clear_route(self) -> None:
        for item in self.route_items:
            if item.scene() is self.scene:
                self.scene.removeItem(item)
        self.route_items.clear()
        self.route_bounds = QRectF()
        self.fit_route_button.setEnabled(False)
        self.location_notice.setVisible(False)

    def clear_station_state(self) -> None:
        for label in getattr(self, "switch_labels_by_code", {}).values():
            label.setBrush(QColor("#ffffff"))
        for item in self.station_state_items:
            if item.scene() is self.scene:
                self.scene.removeItem(item)
        self.station_state_items.clear()

    def _set_track_circuit_base_visible(self, visible: bool) -> None:
        for item in self.track_circuit_base_items:
            item.setVisible(visible)

    def _track_branch_is_active(
        self,
        code: str,
        time_text: str,
        switch_states: dict[str, int] | None = None,
    ) -> bool:
        for switch_code, required_state in self.track_switch_requirements_by_code.get(code, {}).items():
            if switch_states is not None and switch_code in switch_states:
                state = switch_states[switch_code]
            else:
                state, _ = self._switch_state_at(switch_code, time_text)
            if state is not None and state != required_state:
                return False
        return True

    def _displayed_track_state(self, code: str, raw_state: int | None) -> int | None:
        if (
            raw_state == 2
            and code[:9] in getattr(self, "no_white_band_station_codes", set())
        ):
            return 0
        return raw_state

    def _with_switch_section_states(
        self, track_states: dict[str, int], occupancy: dict[str, int],
    ) -> dict[str, int]:
        """Apply turnout section occupancy to the complete track circuit geometry."""
        result = dict(track_states)
        for code, requirements in self.track_switch_requirements_by_code.items():
            if result.get(code) in (0, 1, 2, 4):
                continue
            states = [occupancy[switch] for switch in requirements if switch in occupancy]
            # Occupancy wins over a clear/locked reading from another turnout
            # in the same section. Missing turnout data must not clear a track.
            if 1 in states:
                result[code] = 1
            elif 2 in states and result.get(code) != 1:
                result[code] = 2
        return result

    def _render_station_track_states(self, time_text: str) -> None:
        track_styles = {
            1: ("#ff0000", 4.0, "占用（红光带）"),
            2: ("#ffffff", 4.0, "锁闭且空闲（白光带）"),
            4: ("#808080", 4.0, "未知/故障（灰光带）"),
        }
        has_raw_snapshot = bool(
            self.frame_state_maps_by_station.get(self.station_code[:7])
        )
        if has_raw_snapshot:
            maps = self._frame_state_maps_at(self.station_code, time_text)
            track_states = self._snapshot_states_by_code(
                self.station_code, maps.get("rail_value_map", {}), "轨道电路"
            )
            switch_states = self._snapshot_states_by_code(
                self.station_code, maps.get("switch_value_map", {}), "道岔"
            )
            occupancy = self._snapshot_states_by_code(
                self.station_code, maps.get("switch_occupy_map", {}), "道岔"
            )
            track_states = self._with_switch_section_states(track_states, occupancy)
        else:
            track_states = {
                code: self._track_state_at(code, time_text)[0]
                for code in self.track_events_by_code
                if code.startswith(self.station_code[:7])
            }
            switch_states = None
        for code, state in track_states.items():
            if not code.startswith(self.station_code[:7]):
                continue
            # Locomotive depots use a binary rail map: 1=occupied, 2=clear.
            # Their value 2 is not the interlocking "locked and clear" aspect.
            state = self._displayed_track_state(code, state)
            if not self._track_branch_is_active(code, time_text, switch_states):
                continue
            feature = self.feature_by_code.get(code)
            if not feature or feature.feature_type != "轨道电路":
                continue
            source = (
                f"原始轨道快照 {time_text}"
                if has_raw_snapshot else self._track_state_at(code, time_text)[1]
            )
            if state == 0:
                continue
            if state not in track_styles:
                continue
            color, width, state_name = track_styles[state]
            item = self.scene.addPath(_path(feature.parts), _pen(color, width))
            item.setData(0, feature.feature_type)
            item.setData(1, feature.code)
            item.setData(2, feature.name)
            item.setToolTip(
                f"轨道光带  {feature.name}\n{feature.code}\n状态：{state_name}"
                f"\n显示时刻：{time_text}\n依据：{source}"
                + self._track_switch_requirement_text(code)
            )
            item.setZValue(12 if state == 1 else 11)
            self.station_state_items.append(item)

    def _track_switch_requirement_text(self, code: str) -> str:
        requirements = self.track_switch_requirements_by_code.get(code, {})
        if not requirements:
            return ""
        labels: list[str] = []
        for switch_code, state in requirements.items():
            feature = self.feature_by_code.get(switch_code)
            name = feature.name if feature else switch_code
            labels.append(f"{name}={'定位' if state == 2 else '反位'}")
        return "\n接通条件：" + "、".join(labels)

    def _render_station_switch_states(self, time_text: str) -> None:
        for label in getattr(self, "switch_labels_by_code", {}).values():
            label.setBrush(QColor("#ffffff"))
        valid_states = {2, 3, 4, -1}
        has_raw_snapshot = bool(
            self.frame_state_maps_by_station.get(self.station_code[:7])
        )
        if has_raw_snapshot:
            maps = self._frame_state_maps_at(self.station_code, time_text)
            switch_states = self._snapshot_states_by_code(
                self.station_code, maps.get("switch_value_map", {}), "道岔"
            )
        else:
            switch_states = {
                code: self._switch_state_at(code, time_text)[0]
                for code in self.switch_events_by_code
                if code.startswith(self.station_code[:7])
            }
        occupancy = self._snapshot_states_by_code(
            self.station_code, maps.get("switch_occupy_map", {}), "道岔"
        ) if has_raw_snapshot else {}
        if has_raw_snapshot:
            # Section names are authoritative. Numeric ranges in names such as
            # 15-39DG do not enumerate their member turnouts (e.g. turnout 37).
            section_states = self._snapshot_states_by_code(
                self.station_code, maps.get("rail_value_map", {}), "轨道电路"
            )
            section_occupancy: dict[str, int] = {}
            for track_code, requirements in self.track_switch_requirements_by_code.items():
                track_state = section_states.get(track_code)
                if track_state not in (0, 1, 2) or not self._track_branch_is_active(
                    track_code, time_text, switch_states
                ):
                    continue
                for switch_code in requirements:
                    previous = section_occupancy.get(switch_code)
                    if previous != 1 and (track_state != 0 or previous is None):
                        section_occupancy[switch_code] = track_state
            for switch_code, track_state in section_occupancy.items():
                if occupancy.get(switch_code, -1) == -1:
                    occupancy[switch_code] = track_state
        for code, state in switch_states.items():
            if not code.startswith(self.station_code[:7]):
                continue
            feature = self.feature_by_code.get(code)
            if (
                not feature or feature.feature_type != "道岔"
                or not feature.parts or not feature.parts[0]
            ):
                continue
            source = (
                f"原始道岔快照 {time_text}"
                if has_raw_snapshot else self._switch_state_at(code, time_text)[1]
            )
            if state not in valid_states:
                continue
            item = self._add_switch_position(feature, state, source)
            occupy_state = occupancy.get(code)
            occupancy_names = {0: "空闲/无白光带", 1: "占用（红光带）",
                               2: "锁闭且空闲（白光带）", -1: "占用/锁闭未知"}
            if occupy_state in occupancy_names:
                item.setToolTip(item.toolTip() + "\n" + occupancy_names[occupy_state])
            if occupy_state in (1, 2) and state in (2, 3):
                pen = item.pen()
                pen.setColor(QColor("#ff0000" if occupy_state == 1 else "#ffffff"))
                item.setPen(pen)
            label = getattr(self, "switch_labels_by_code", {}).get(code)
            if label is not None:
                label.setBrush(QColor({
                    2: "#99ff33", 3: "#ffa500", 4: "#000000", -1: "#808080",
                }[state]))
            self.station_state_items.append(item)

    @staticmethod
    def _codes(value: str) -> list[str]:
        return [x.strip().split("=", 1)[0] for x in str(value or "").split(",") if x.strip()]

    def highlight_route(self, row: dict[str, str]) -> None:
        self.stop_playback()
        self.stop_station_signal_playback(exit_mode=True)
        self.current_route_row = dict(row)
        self.current_frame_time = self._route_reference_time(self.current_route_row)
        for button in self.phase_buttons.values():
            button.setEnabled(True)
        self.play_button.setEnabled(len(self._route_change_times(self.current_route_row)) > 1)
        self.show_route_phase("full")

    def highlight_feature(self, code: str = "", name: str = "",
                          feature_type: str = "", station_code: str = "") -> bool:
        """按地图编码或设备名称定位、缩放并高亮单个要素。"""
        self.stop_playback()
        self.stop_station_signal_playback(exit_mode=True)
        self.clear_route()

        feature = None
        for candidate_code in self._codes(code):
            candidate = self.feature_by_code.get(candidate_code)
            if candidate and (not feature_type or candidate.feature_type == feature_type):
                feature = candidate
                break

        requested_name = str(name or "").strip()
        if feature is None and requested_name:
            name_candidates = [requested_name]
            for suffix in ("-L列车", "L列车", "-列车", "列车", "(L)", "（L）"):
                if requested_name.endswith(suffix):
                    simplified = requested_name[:-len(suffix)].rstrip("- ")
                    if simplified:
                        name_candidates.append(simplified)
            normalized_names = {value.casefold() for value in name_candidates}
            requested_yard = str(station_code or "").strip()[:9]
            feature = next(
                (
                    item
                    for group_name, group in self.features.items()
                    if group_name != "标签"
                    for item in group
                    if (not feature_type or item.feature_type == feature_type)
                    and item.name.strip().casefold() in normalized_names
                    and (not requested_yard or item.code.startswith(requested_yard))
                ),
                None,
            )

        if feature is None or not feature.parts or not feature.parts[0]:
            label = requested_name or str(code or "").strip() or "未命名设备"
            yard_text = f"（场码 {station_code}）" if station_code else ""
            message = (
                f"无法定位：{feature_type or '要素'} {label}{yard_text}。"
                "该异常表示 .map 中没有对应对象，因此不存在可展示的地图坐标。"
            )
            self.location_notice.setText("⚠ " + message)
            self.location_notice.setStyleSheet(
                "color:#9a3412;background:#fff7ed;border:1px solid #fdba74;"
                "border-radius:5px;padding:7px 10px;font-weight:600;"
            )
            self.location_notice.setVisible(True)
            self.info.setText(message)
            self.fit_station()
            return False

        if feature.feature_type in {"轨道", "轨道电路"}:
            item = self.scene.addPath(_path(feature.parts), _pen("#ff922b", 7.0))
            self._tag(item, feature)
            item.setZValue(15)
            self.route_items.append(item)
            self.route_bounds = _feature_rect(feature)
        else:
            self._highlight_point(feature.code, "#ff922b", 5.0)

        self._add_feature_locator(feature)

        self.fit_route_button.setEnabled(True)
        located_text = (
            f"已定位异常要素：{feature.feature_type} {feature.name or '未命名'}　"
            f"{feature.code}"
        )
        self.location_notice.setText("⌖ " + located_text)
        self.location_notice.setStyleSheet(
            "color:#075985;background:#f0f9ff;border:1px solid #7dd3fc;"
            "border-radius:5px;padding:7px 10px;font-weight:600;"
        )
        self.location_notice.setVisible(True)
        self.info.setText(located_text + "；橙色线条及十字标记为目标位置")
        self._focus_feature(feature)
        return True

    @staticmethod
    def _feature_anchor(feature: MapFeature) -> QPointF:
        points = [point for part in feature.parts for point in part]
        if not points:
            return QPointF()
        x, y = points[len(points) // 2]
        return QPointF(x, y)

    def _add_feature_locator(self, feature: MapFeature) -> None:
        """叠加固定屏幕尺寸的十字准星和名称，缩放后仍清晰可见。"""
        anchor = self._feature_anchor(feature)
        color = QColor("#ff922b")
        marker_pen = QPen(color, 2.6)
        marker_pen.setCosmetic(True)
        marker_items = [
            self.scene.addEllipse(-17, -17, 34, 34, marker_pen, QBrush(Qt.BrushStyle.NoBrush)),
            self.scene.addLine(-24, 0, 24, 0, marker_pen),
            self.scene.addLine(0, -24, 0, 24, marker_pen),
        ]
        for item in marker_items:
            item.setPos(anchor)
            item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
            item.setZValue(30)
            self._tag(item, feature)
            self.route_items.append(item)
        # 作为准星子项使用局部像素偏移，避免地图倍率把文字甩到视口外。
        label = QGraphicsSimpleTextItem(
            f"异常要素：{feature.name or feature.code}", marker_items[0]
        )
        label.setFont(QFont(self.font().family(), 11, QFont.Weight.Bold))
        label.setBrush(color)
        label.setPos(20, -34)
        label.setZValue(31)
        self._tag(label, feature)

    def _focus_feature(self, feature: MapFeature) -> None:
        """以适中倍率显示异常要素及其周边线路。"""
        viewport = self.view.viewport().size()
        aspect = viewport.width() / max(1, viewport.height())
        target = feature_focus_rect(
            self.scene.sceneRect(), _feature_rect(feature),
            self._feature_anchor(feature), aspect,
        )
        self.route_bounds = _feature_rect(feature)
        if self.route_bounds.isNull():
            anchor = self._feature_anchor(feature)
            self.route_bounds = QRectF(anchor.x(), anchor.y(), 0.0000001, 0.0000001)
        self.view.fitInView(target, Qt.AspectRatioMode.KeepAspectRatio)
        self.view.centerOn(self._feature_anchor(feature))
        self._update_label_visibility()

    @staticmethod
    def _route_reference_time(row: dict[str, str]) -> str:
        return (
            row.get("complete_route_full_open_time", "")
            or row.get("route_full_open_time", "")
            or row.get("open_time", "")
        )

    def load_anomalies(self, path: str | Path) -> None:
        """Load reportable anomaly rows and expose their timestamps to replay."""
        events: dict[str, list[dict[str, str]]] = {}
        anomaly_path = Path(path)
        if anomaly_path.exists():
            with anomaly_path.open("r", encoding="utf-8-sig", newline="") as fh:
                for row in csv.DictReader(fh):
                    time_text = str(row.get("time", "")).strip()
                    if not time_text:
                        continue
                    station = str(row.get("station_code", "")).strip()
                    if station and self.station_code and not station.startswith(
                        str(self.station_code)[:7]
                    ):
                        continue
                    events.setdefault(time_text, []).append({
                        "category": str(row.get("category", "")).strip() or "异常",
                        "object_name": str(row.get("object_name", "")).strip(),
                        "source_ip": str(row.get("source_ip", "")).strip(),
                        "source_port": str(row.get("source_port", "")).strip(),
                        "detail": str(row.get("detail", "")).strip(),
                    })
        self.anomaly_events_by_time = events
        self._invalidate_station_time_caches()
        self._update_station_signal_play_button()

    def _station_frame_times(self, station_code: str) -> list[str]:
        exact = self.frame_times_by_station.get(station_code, [])
        if exact:
            return exact
        prefix = station_code[:7]
        return sorted({
            time_text
            for code, times in self.frame_times_by_station.items() if code.startswith(prefix)
            for time_text in times
        })

    def _invalidate_station_time_caches(self) -> None:
        self.station_change_times_cache = {}
        self.station_raw_signal_times_cache = {}

    def _station_signal_change_times(self, station_code: str) -> list[str]:
        prefix = str(station_code)[:7]
        cache = getattr(self, "station_change_times_cache", None)
        if cache is None:
            cache = self.station_change_times_cache = {}
        if prefix in cache:
            return cache[prefix]
        event_times = {
            time_text
            for events_by_code in (
                getattr(self, "signal_events_by_code", {}),
                getattr(self, "track_events_by_code", {}),
                getattr(self, "switch_events_by_code", {}),
            )
            for code, events in events_by_code.items() if code.startswith(prefix)
            for time_text, _, _ in events
            if time_text
        }
        event_times.update(self._station_raw_signal_change_times(prefix))
        event_times.update(getattr(self, "anomaly_events_by_time", {}))
        result = sorted(event_times)
        cache[prefix] = result
        return result

    def _station_raw_signal_change_times(self, station_code: str) -> list[str]:
        prefix = str(station_code)[:7]
        cache = getattr(self, "station_raw_signal_times_cache", None)
        if cache is None:
            cache = self.station_raw_signal_times_cache = {}
        if prefix in cache:
            return cache[prefix]
        station_maps = getattr(self, "frame_state_maps_by_station", {}).get(
            prefix, {}
        )
        previous: tuple[dict[str, int], dict[str, int], dict[str, int]] | None = None
        change_times: list[str] = []
        for time_text in sorted(station_maps):
            current = tuple(
                self._snapshot_states_by_code(
                    station_code,
                    station_maps[time_text].get(key, {}),
                    feature_type,
                )
                for key, feature_type in (
                    ("signal_value_map", "信号机"),
                    ("switch_value_map", "道岔"),
                    ("rail_value_map", "轨道电路"),
                )
            )
            if previous is None or current != previous:
                change_times.append(time_text)
            previous = current
        cache[prefix] = change_times
        return change_times

    def _snapshot_states_by_code(
        self,
        station_code: str,
        values: dict[str, int],
        feature_type: str,
    ) -> dict[str, int]:
        """Resolve a raw ValueMap to map device codes without losing yard identity."""
        prefix = str(station_code)[:7]
        features = getattr(self, "feature_by_code", {})
        cache = getattr(self, "snapshot_name_codes_cache", None)
        if cache is None or getattr(self, "snapshot_name_codes_features", None) is not features:
            cache = self.snapshot_name_codes_cache = {}
            self.snapshot_name_codes_features = features
        result: dict[str, int] = {}
        for identity, value in values.items():
            feature = features.get(identity)
            if feature and feature.feature_type == feature_type and identity.startswith(prefix):
                result[identity] = value
                continue
            source_station, separator, raw_name = str(identity).partition("|")
            name = raw_name if separator else str(identity)
            source_prefix = source_station if separator else prefix
            cache_key = (source_prefix, feature_type, name)
            codes = cache.get(cache_key)
            if codes is None:
                codes = tuple(
                    code for code, candidate in features.items()
                    if candidate.feature_type == feature_type
                    and code.startswith(source_prefix)
                    and candidate.name == name
                )
                cache[cache_key] = codes
            if codes:
                for code in codes:
                    result[code] = value
            else:
                result[str(identity)] = value
        return result

    def _station_raw_signal_states_at(
        self, station_code: str, time_text: str
    ) -> dict[str, int]:
        station_maps = getattr(self, "frame_state_maps_by_station", {}).get(
            str(station_code)[:7], {}
        )
        selected_time = max((value for value in station_maps if value <= time_text), default="")
        if not selected_time:
            return {}
        values = station_maps[selected_time].get("signal_value_map", {})
        return self._snapshot_states_by_code(station_code, values, "信号机")

    def _station_raw_signal_changes_at(
        self, station_code: str, time_text: str
    ) -> list[tuple[str, int]]:
        return self._station_raw_changes_at(
            station_code, time_text, "signal_value_map", "信号机"
        )

    def _station_raw_changes_at(
        self, station_code: str, time_text: str, map_key: str, feature_type: str
    ) -> list[tuple[str, int]]:
        station_maps = getattr(self, "frame_state_maps_by_station", {}).get(
            str(station_code)[:7], {}
        )
        if time_text not in station_maps:
            return []
        times = sorted(station_maps)
        index = bisect.bisect_left(times, time_text)
        current = self._snapshot_states_by_code(
            station_code,
            station_maps[time_text].get(map_key, {}),
            feature_type,
        )
        previous = (
            self._snapshot_states_by_code(
                station_code,
                station_maps[times[index - 1]].get(map_key, {}),
                feature_type,
            )
            if index > 0 else {}
        )
        return sorted(
            ((code, value) for code, value in current.items() if previous.get(code) != value),
            key=lambda item: item[0],
        )

    @staticmethod
    def _station_changes_at(
        events_by_code: dict[str, list[tuple[str, int, int | None]]],
        station_code: str,
        time_text: str,
    ) -> list[tuple[str, int]]:
        prefix = str(station_code)[:7]
        return sorted(
            {
                (code, value)
                for code, events in events_by_code.items() if code.startswith(prefix)
                for event_time, value, _ in events if event_time == time_text
            },
            key=lambda item: item[0],
        )

    def _station_signal_changes_at(self, station_code: str, time_text: str) -> list[tuple[str, int]]:
        if getattr(self, "frame_state_maps_by_station", {}).get(str(station_code)[:7]):
            return self._station_raw_signal_changes_at(station_code, time_text)
        return self._station_changes_at(self.signal_events_by_code, station_code, time_text)

    def _update_station_signal_play_button(self) -> None:
        frame_times = self._station_signal_change_times(self.station_code)
        enabled = bool(self.features) and bool(frame_times)
        self.station_signal_play_button.setEnabled(enabled)
        self.station_signal_slider.setEnabled(enabled)
        self.station_signal_slider.blockSignals(True)
        self.station_signal_slider.setRange(0, max(0, len(frame_times) - 1))
        if frame_times:
            index = (
                bisect.bisect_left(frame_times, self.station_signal_frame_time)
                if self.station_signal_frame_time in frame_times else 0
            )
            self.station_signal_slider.setValue(index)
        else:
            index = 0
            self.station_signal_slider.setValue(0)
        self.station_signal_slider.blockSignals(False)
        self._update_station_signal_slider_labels(frame_times, index)

    def _update_station_signal_slider_labels(
        self, frame_times: list[str], index: int
    ) -> None:
        if not frame_times:
            self.station_signal_slider_index.setText("0/0")
            self.station_signal_slider_time.setText("尚无变化时间点")
            return
        index = max(0, min(index, len(frame_times) - 1))
        self.station_signal_slider_index.setText(f"{index + 1}/{len(frame_times)}")
        self.station_signal_slider_time.setText(frame_times[index])

    def _set_station_signal_slider_time(self, time_text: str) -> None:
        frame_times = self._station_signal_change_times(self.station_code)
        if not frame_times:
            self._update_station_signal_slider_labels([], 0)
            return
        index = bisect.bisect_left(frame_times, time_text)
        index = max(0, min(index, len(frame_times) - 1))
        self.station_signal_slider.blockSignals(True)
        self.station_signal_slider.setValue(index)
        self.station_signal_slider.blockSignals(False)
        self._update_station_signal_slider_labels(frame_times, index)

    def _seek_station_signal_frame(self, index: int) -> None:
        frame_times = self._station_signal_change_times(self.station_code)
        if not frame_times:
            return
        index = max(0, min(index, len(frame_times) - 1))
        self.stop_playback()
        self.stop_station_signal_playback()
        entering_mode = not self.station_signal_mode
        self.station_signal_mode = True
        self.station_signal_frame_time = frame_times[index]
        self._update_station_signal_slider_labels(frame_times, index)
        self._show_station_signal_frame(self.station_signal_frame_time)
        if entering_mode:
            self.fit_station()

    def _route_change_times(self, row: dict[str, str]) -> list[str]:
        signal_codes = set(self._codes(
            row.get("complete_signal_chain_codes", "") or row.get("signal_chain_codes", "")
        ))
        signal_codes.update(self._codes(row.get("open_signal_code", "")))
        signal_codes.update(self._codes(row.get("via_signal_codes", "")))
        signal_codes.update(self._codes(row.get("end_signal_codes", "")))
        end_signal_codes = set(self._codes(
            row.get("complete_end_signal_codes", "") or row.get("end_signal_codes", "")
        ))

        track_codes = set(self._codes(
            row.get("complete_track_circuit_codes", "") or row.get("track_circuit_codes", "")
        ))
        track_codes.update(self._codes(row.get("approach_track_circuit_codes", "")))

        reference_time = self._route_reference_time(row)
        times: set[str] = set()
        for code in signal_codes:
            events = self.signal_events_by_code.get(code, [])
            if code in end_signal_codes:
                times.update(
                    time_text for time_text, _, _ in events if time_text <= reference_time
                )
                continue
            cycle_end = self._device_cycle_end_time(events, reference_time, {3}, 4)
            times.update(
                time_text for time_text, _, _ in events
                if not cycle_end or time_text <= cycle_end
            )
        for code in track_codes:
            events = self.track_events_by_code.get(code, [])
            cycle_end = self._device_cycle_end_time(events, reference_time, {1, 2}, 0)
            times.update(
                time_text for time_text, _, _ in events
                if not cycle_end or time_text <= cycle_end
            )
        route_start_time = (
            row.get("complete_route_set_start_time", "")
            or row.get("route_set_start_time", "")
            or row.get("open_time", "")
        )
        route_end_time = (
            row.get("complete_route_end_time", "")
            or row.get("route_end_time", "")
            or row.get("close_time", "")
        )
        if route_start_time:
            times = {time_text for time_text in times if time_text >= route_start_time}
            times.add(route_start_time)
        if route_end_time:
            times = {time_text for time_text in times if time_text <= route_end_time}
            times.add(route_end_time)
        # 候选进路往往只有一个可用的回放时点(开放时刻)。此时构造一段推断轴:
        # 起点 = 开放时刻(或进路开始办理时刻),止点 = 该站日志记录的最后时刻,
        # 使这类进路也能自动回放/阶段导航。
        if len(times) < 2:
            anchor = max(
                filter(bool, (
                    row.get("complete_route_full_open_time", ""),
                    row.get("route_full_open_time", ""),
                    row.get("route_set_start_time", ""),
                    row.get("complete_route_set_start_time", ""),
                    row.get("open_time", ""),
                )),
                default="",
            )
            prefix = str(row.get("station_code", ""))[:7]
            station_end = ""
            for code, frame_times in self.frame_times_by_station.items():
                if not code.startswith(prefix):
                    continue
                if frame_times:
                    candidate_end = frame_times[-1]
                    if not station_end or candidate_end > station_end:
                        station_end = candidate_end
            if anchor and (not station_end or station_end < anchor):
                station_end = anchor
            if anchor and station_end:
                times.add(anchor)
                times.add(station_end)
        return sorted(times)

    def navigate_route_phase(self, phase: str) -> None:
        self.stop_playback()
        if self.station_signal_mode:
            self.stop_station_signal_playback()
            self._navigate_station_signal_frame(phase)
            return
        self.stop_station_signal_playback(exit_mode=True)
        self.show_route_phase(phase)

    def _navigate_station_signal_frame(self, phase: str) -> None:
        """在全站回放模式中按设备变化帧前后移动。"""
        frame_times = self._station_signal_change_times(self.station_code)
        if not frame_times:
            return
        if self.station_signal_frame_time in frame_times:
            index = frame_times.index(self.station_signal_frame_time)
        else:
            index = bisect.bisect_left(frame_times, self.station_signal_frame_time)
            index = max(0, min(index, len(frame_times) - 1))
        if phase == "before":
            index = max(0, index - 1)
        elif phase == "after":
            index = min(len(frame_times) - 1, index + 1)
        self.station_signal_frame_time = frame_times[index]
        self._show_station_signal_frame(self.station_signal_frame_time)

    def _update_station_frame_navigation(self, frame_times: list[str]) -> None:
        """更新全站回放的单帧按钮状态和边界。"""
        if not frame_times:
            for button in self.phase_buttons.values():
                button.setEnabled(False)
                button.setChecked(False)
            return
        index = (
            frame_times.index(self.station_signal_frame_time)
            if self.station_signal_frame_time in frame_times else 0
        )
        self.before_button.setEnabled(index > 0)
        self.full_button.setEnabled(True)
        self.after_button.setEnabled(index < len(frame_times) - 1)
        self.before_button.setChecked(False)
        self.full_button.setChecked(True)
        self.after_button.setChecked(False)
        self.before_button.setToolTip("查看全站设备回放的前一变化帧")
        self.full_button.setToolTip("重新显示当前全站设备帧")
        self.after_button.setToolTip("查看全站设备回放的后一变化帧")

    def _restore_route_frame_navigation(self) -> None:
        """退出全站回放后恢复进路回放按钮状态。"""
        enabled = bool(self.current_route_row)
        reference_time = self._route_reference_time(self.current_route_row) if enabled else ""
        for name, button in self.phase_buttons.items():
            button.setEnabled(enabled)
            button.setChecked(
                enabled and name == "full" and self.current_frame_time == reference_time
            )
            button.setToolTip("")

    def toggle_playback(self, checked: bool) -> None:
        if not checked:
            self.stop_playback()
            return
        if not self.current_route_row:
            self.stop_playback()
            return
        returning_from_station = self.station_signal_mode
        self.stop_station_signal_playback(exit_mode=True)
        frame_times = self._route_change_times(self.current_route_row)
        if len(frame_times) < 2:
            self.stop_playback()
            return
        reference_time = self._route_reference_time(self.current_route_row)
        if not self.current_frame_time or self.current_frame_time >= frame_times[-1]:
            restart_time = reference_time if reference_time in frame_times else frame_times[0]
            self.current_frame_time = restart_time
            render_phase = "full" if restart_time == reference_time else "before"
            self._render_route(self.current_route_row, restart_time, render_phase)
        elif returning_from_station:
            render_phase = (
                "before" if self.current_frame_time < reference_time
                else "full" if self.current_frame_time == reference_time
                else "after"
            )
            self._render_route(self.current_route_row, self.current_frame_time, render_phase)
        self.play_button.setText("Ⅱ 暂停播放")
        self.play_timer.start()

    def stop_playback(self) -> None:
        self.play_timer.stop()
        self.play_button.setChecked(False)
        self.play_button.setText("▶ 自动播放")

    def _advance_playback(self) -> None:
        if not self.current_route_row:
            self.stop_playback()
            return
        frame_times = self._route_change_times(self.current_route_row)
        index = bisect.bisect_right(frame_times, self.current_frame_time)
        if index >= len(frame_times):
            self.stop_playback()
            return
        time_text = frame_times[index]
        reference_time = self._route_reference_time(self.current_route_row)
        self.current_frame_time = time_text
        for name, button in self.phase_buttons.items():
            button.setChecked(name == "full" and time_text == reference_time)
        render_phase = (
            "before" if time_text < reference_time
            else "full" if time_text == reference_time
            else "after"
        )
        self._render_route(self.current_route_row, time_text, render_phase)
        if index == len(frame_times) - 1:
            self.stop_playback()
            self.info.setText(self.info.text() + "　自动播放已到进路中止")

    def toggle_station_signal_playback(self, checked: bool) -> None:
        if not checked:
            self.stop_station_signal_playback()
            return
        frame_times = self._station_signal_change_times(self.station_code)
        if not frame_times:
            self.stop_station_signal_playback(exit_mode=True)
            return
        self.stop_playback()
        entering_mode = not self.station_signal_mode
        self.station_signal_mode = True
        if entering_mode or not self.station_signal_frame_time or self.station_signal_frame_time >= frame_times[-1]:
            self.station_signal_frame_time = frame_times[0]
            self._show_station_signal_frame(self.station_signal_frame_time)
            self.fit_station()
        self.station_signal_play_button.setText("Ⅱ 暂停全站回放")
        self.station_signal_timer.start()

    def stop_station_signal_playback(self, exit_mode: bool = False) -> None:
        self.station_signal_timer.stop()
        self.station_signal_play_button.setChecked(False)
        self.station_signal_play_button.setText("▶ 全站设备回放")
        if exit_mode:
            self.station_signal_mode = False
            self.station_signal_frame_time = ""
            self.signal_detail_panel.setVisible(False)
            self.signal_detail_view.clear()
            self.signal_detail_time.setText("等待全站回放")
            self.clear_station_state()
            self._set_track_circuit_base_visible(True)
            self._restore_route_frame_navigation()

    def _advance_station_signal_playback(self) -> None:
        frame_times = self._station_signal_change_times(self.station_code)
        index = bisect.bisect_right(frame_times, self.station_signal_frame_time)
        if index >= len(frame_times):
            self.stop_station_signal_playback()
            return
        self.station_signal_frame_time = frame_times[index]
        self._show_station_signal_frame(self.station_signal_frame_time)
        if index == len(frame_times) - 1:
            self.stop_station_signal_playback()
            self.info.setText(self.info.text() + "　全站设备回放已结束")

    def _show_station_signal_frame(self, time_text: str) -> None:
        frame_times = self._station_signal_change_times(self.station_code)
        self._set_station_signal_slider_time(time_text)
        self.route_shunting_signal_codes.clear()
        self.clear_route()
        self.clear_station_state()
        self._set_track_circuit_base_visible(False)
        self._update_station_frame_navigation(frame_times)
        self.set_signal_time(time_text, raw_signal_values=True)
        self._update_signal_details(time_text)
        self._render_station_track_states(time_text)
        self._render_station_switch_states(time_text)
        signal_changes = self._station_signal_changes_at(self.station_code, time_text)
        raw_signal_replay = bool(
            self.frame_state_maps_by_station.get(self.station_code[:7])
        )
        track_changes = (
            self._station_raw_changes_at(
                self.station_code, time_text, "rail_value_map", "轨道电路"
            )
            if raw_signal_replay
            else self._station_changes_at(
                self.track_events_by_code, self.station_code, time_text
            )
        )
        switch_changes = (
            self._station_raw_changes_at(
                self.station_code, time_text, "switch_value_map", "道岔"
            )
            if raw_signal_replay
            else self._station_changes_at(
                self.switch_events_by_code, self.station_code, time_text
            )
        )
        change_labels: list[str] = []
        signal_state_names = (
            SIGNAL_ASPECT_LABELS
            if raw_signal_replay else {3: "开放", 4: "关闭"}
        )
        typed_changes = (
            [("信号", code, value, signal_state_names) for code, value in signal_changes]
            + [("光带", code, value, {
                0: "空闲", 1: "占用", 2: "锁闭", 4: "未知",
            }) for code, value in track_changes]
            + [("道岔", code, value, {
                2: "定位", 3: "反位", 4: "转换中", -1: "未知",
            }) for code, value in switch_changes]
        )
        for device_type, code, value, state_names in typed_changes[:8]:
            feature = self.feature_by_code.get(code)
            name = feature.name if feature else code
            state_name = state_names.get(value, str(value))
            change_labels.append(f"{device_type}{name}={state_name}")
        change_text = "、".join(change_labels) or "无可识别设备"
        if len(typed_changes) > len(change_labels):
            change_text += f" 等{len(typed_changes)}项"
        anomalies = getattr(self, "anomaly_events_by_time", {}).get(time_text, [])
        anomaly_text = f"；异常记录 {len(anomalies)}" if anomalies else ""
        title_warning = " ⚠" if anomalies else ""
        self.title.setText(
            f"{self.station_name}{title_warning}  ·  {self.station_code}（全站设备回放）"
        )
        self.info.setText(
            f"全站设备回放　状态时刻 {time_text}　本帧变化：信号{len(signal_changes)}、"
            f"光带{len(track_changes)}、道岔{len(switch_changes)}；{change_text}"
            f"{anomaly_text}　下一帧直接跳至下一次设备变化或异常"
        )

    def _update_signal_details(self, time_text: str) -> None:
        """Render the raw ValueMap snapshots used by the TDCS replay."""
        maps = self._frame_state_maps_at(self.station_code, time_text)
        frame_times = self._station_signal_change_times(self.station_code)
        frame_index = bisect.bisect_left(frame_times, time_text) + 1 if frame_times else 0
        signal_times = self._station_raw_signal_change_times(self.station_code)
        if not signal_times:
            signal_times = sorted({
                event_time
                for code, events in self.signal_events_by_code.items()
                if code.startswith(self.station_code[:7])
                for event_time, _, _ in events
                if event_time
            })
        signal_index = bisect.bisect_left(signal_times, time_text) + 1 if signal_times else 0
        changed_signals = []
        for code, _ in self._station_signal_changes_at(self.station_code, time_text):
            feature = self.feature_by_code.get(code)
            changed_signals.append(feature.name if feature and feature.name else code)
        labels = (
            ("signalValueMap", "signal_value_map"),
            ("switchValueMap", "switch_value_map"),
            ("railValueMap", "rail_value_map"),
            ("switchOccupyMap", "switch_occupy_map"),
        )
        anomalies = getattr(self, "anomaly_events_by_time", {}).get(time_text, [])
        changed_text = "、".join(changed_signals) if changed_signals else "无信号变化"
        lines = [
            f"状态时刻：{time_text}",
            f"回放帧索引：{frame_index}/{len(frame_times)}",
            f"信号变化时间点索引：{signal_index}/{len(signal_times)}",
            f"本帧变化信号：{changed_text}",
            f"本帧异常记录：{len(anomalies)}",
            "",
        ]
        if anomalies:
            lines.append("异常记录：")
            lines.extend(
                f"- {item['category']}｜{item['object_name']}｜"
                f"{item.get('source_ip', '')}:{item.get('source_port', '')}｜"
                f"{item['detail']}"
                for item in anomalies
            )
            lines.append("")
        for label, key in labels:
            values = maps.get(key, {})
            display_values: dict[str, int] = {}
            for identity, value in values.items():
                feature = self.feature_by_code.get(identity)
                name = feature.name if feature and feature.name else str(identity).split("|", 1)[-1]
                if name not in display_values or display_values[name] == value:
                    display_values[name] = value
                else:
                    display_values[f"{name}({str(identity)[:9]})"] = value
            entries = ", ".join(f"{name}={value}" for name, value in display_values.items())
            lines.append(f"{label}: {{{entries}}}")
            lines.append("")
        self.signal_detail_view.setPlainText("\n".join(lines).rstrip())
        anomaly_suffix = f" · 异常 {len(anomalies)}" if anomalies else ""
        self.signal_detail_time.setText(
            f"{self.station_name} · 回放帧 {frame_index}/{len(frame_times)}"
            f" · 原始设备状态快照{anomaly_suffix}"
        )
        self.signal_detail_panel.setVisible(True)

    def load_frame_state_maps(self, path: str | Path) -> None:
        """Load raw station ValueMap snapshots exported by the extractor."""
        self.apply_frame_state_maps(prepare_frame_state_maps(
            path, getattr(self, "feature_by_code", {}),
        ))

    def apply_frame_state_maps(
        self,
        prepared: tuple[dict[str, dict[str, dict[str, dict[str, int]]]], set[str]],
    ) -> None:
        self.frame_state_maps_by_station, self.no_white_band_station_codes = prepared
        self._invalidate_station_time_caches()
        self._update_station_signal_play_button()

    def _frame_state_maps_at(self, station_code: str, time_text: str) -> dict[str, dict[str, int]]:
        station_maps = self.frame_state_maps_by_station.get(str(station_code)[:7], {})
        if not station_maps:
            station_maps = {
                time_text: {
                    "signal_value_map": {
                        (self.feature_by_code.get(code).name if self.feature_by_code.get(code) else code): self._event_state_at(events, time_text)[0] or 0
                        for code, events in self.signal_events_by_code.items() if code.startswith(station_code[:7])
                    },
                    "switch_value_map": {
                        (self.feature_by_code.get(code).name if self.feature_by_code.get(code) else code): self._event_state_at(events, time_text)[0] or 0
                        for code, events in self.switch_events_by_code.items() if code.startswith(station_code[:7])
                    },
                    "rail_value_map": {
                        (self.feature_by_code.get(code).name if self.feature_by_code.get(code) else code): self._event_state_at(events, time_text)[0] or 0
                        for code, events in self.track_events_by_code.items() if code.startswith(station_code[:7])
                    },
                    "switch_occupy_map": {},
                }
            }
        selected_time = time_text if time_text in station_maps else max(
            (value for value in station_maps if value <= time_text), default=""
        )
        return station_maps.get(selected_time, next(iter(station_maps.values())))

    def show_route_phase(self, phase: str) -> None:
        if not self.current_route_row:
            return
        row = self.current_route_row
        phase = phase if phase in self.phase_buttons else "full"
        self.route_phase = phase
        reference_time = self._route_reference_time(row)
        frame_times = self._route_change_times(row)
        if not frame_times:
            frame_times = self._station_frame_times(row.get("station_code", ""))
        if phase == "full" or not self.current_frame_time:
            time_text = reference_time
        elif phase == "before":
            index = bisect.bisect_left(frame_times, self.current_frame_time) - 1
            if index < 0:
                route_start_time = (
                    row.get("complete_route_set_start_time", "")
                    or row.get("route_set_start_time", "")
                    or row.get("open_time", "")
                )
                detail = f"\n起始时刻：{route_start_time}" if route_start_time else ""
                QMessageBox.information(
                    self,
                    "已到进路开始",
                    "当前已是该进路允许查看的第一帧，不能继续查看前一帧。" + detail,
                )
                return
            time_text = frame_times[index]
        else:
            index = bisect.bisect_right(frame_times, self.current_frame_time)
            if index >= len(frame_times):
                route_end_time = (
                    row.get("complete_route_end_time", "")
                    or row.get("route_end_time", "")
                    or row.get("close_time", "")
                )
                detail = f"\n截止时刻：{route_end_time}" if route_end_time else ""
                QMessageBox.information(
                    self,
                    "已到进路结束",
                    "当前已是该进路允许查看的最后一帧，不能继续查看后一帧。" + detail,
                )
                return
            time_text = frame_times[index]
        self.current_frame_time = time_text
        for name, button in self.phase_buttons.items():
            button.setChecked(name == "full" and time_text == reference_time)
        render_phase = (
            "before" if time_text < reference_time
            else "full" if time_text == reference_time
            else "after"
        )
        self._render_route(row, time_text, render_phase)

    def _render_route(self, row: dict[str, str], display_time: str, phase: str) -> None:
        station_code = row.get("station_code", "")
        if self.map_path and station_code and station_code[:7] != self.station_code:
            self.load_station(self.map_path, station_code)
        self.title.setText(f"{self.station_name}  ·  {self.station_code}（进路回放）")
        complete_signal_codes = self._codes(
            row.get("complete_signal_chain_codes", "") or row.get("signal_chain_codes", "")
        )
        complete_end_codes = set(self._codes(
            row.get("complete_end_signal_codes", "") or row.get("end_signal_codes", "")
        ))
        route_open_codes = set(complete_signal_codes) - complete_end_codes
        if not route_open_codes:
            route_open_codes = set(self._codes(row.get("open_signal_code", ""))) | set(
                self._codes(row.get("via_signal_codes", ""))
            )
        # Type 2 denotes a train/shunting combination signal.  When the selected
        # route is a shunting route, every participating type-2 signal uses its white
        # shunting aspect, including intermediate signals such as XI.
        self.route_shunting_signal_codes = set()
        start_features = [
            self.feature_by_code.get(code)
            for code in self._codes(row.get("open_signal_code", ""))
        ]
        route_mode = row.get("route_mode", "")
        is_shunting_route = route_mode == "调车" or (
            not route_mode and any(
                feature and (
                    feature.function_type == 5
                    or (feature.function_type == 2 and feature.name.upper().startswith("S"))
                )
                for feature in start_features
            )
        )
        if is_shunting_route:
            self.route_shunting_signal_codes = {
                code for code in route_open_codes
                if (self.feature_by_code.get(code)
                    and self.feature_by_code[code].function_type == 2)
            }
        inferred_open = route_open_codes if phase != "before" else set()
        # Keep a topology-only terminal visible, but only freeze it closed when the
        # selected route's reference frame actually records a closed aspect.
        inferred_closed: set[str] = set()
        active_signal_codes = inferred_open | complete_end_codes
        if phase == "before":
            active_signal_codes |= route_open_codes
        reference_time = self._route_reference_time(row)
        released_signal_codes = {
            code for code in route_open_codes
            if (
                cycle_end := self._device_cycle_end_time(
                    self.signal_events_by_code.get(code, []), reference_time, {3}, 4
                )
            )
            and display_time >= cycle_end
        }
        closed_terminal_codes = self._closed_terminal_codes_at(
            complete_end_codes, reference_time
        )
        path_codes = self._codes(
            row.get("complete_track_circuit_codes", "") or row.get("track_circuit_codes", "")
        )
        start_signal_codes = self._codes(row.get("open_signal_code", ""))
        approach_codes = self._codes(row.get("approach_track_circuit_codes", ""))
        if not approach_codes and start_signal_codes:
            approach_codes = list(
                self.signal_adjacent_tracks.get(start_signal_codes[0], set()) - set(path_codes)
            )
        first_track_code = path_codes[0] if path_codes else ""
        last_track_code = path_codes[-1] if path_codes else ""
        self.set_signal_time(
            display_time or None, inferred_open, inferred_closed, set(path_codes), active_signal_codes,
            set(), released_signal_codes | closed_terminal_codes,
            raw_signal_values=True,
        )
        self.clear_route()
        open_time = row.get("complete_route_full_open_time", "") or row.get("open_time", "")
        route_color = "#9b6bdf" if row.get("signal_source", "").lower() == "yd" else "#20c760"
        route_color_name = "紫色" if row.get("signal_source", "").lower() == "yd" else "绿色"
        for code in path_codes:
            feature = self.feature_by_code.get(code)
            if not feature:
                continue
            if not self._track_branch_is_active(code, display_time):
                continue
            cycle_end = self._device_cycle_end_time(
                self.track_events_by_code.get(code, []), reference_time, {1, 2}, 0
            )
            if cycle_end and display_time >= cycle_end:
                self.route_bounds = self.route_bounds.united(_feature_rect(feature))
                continue
            state, source = self._track_state_at(code, display_time)
            state = self._displayed_track_state(code, state)
            was_occupied = self._track_was_occupied(code, open_time, display_time)
            configured_tracks = self.configured_tracks_by_station.get(code[:9], set())
            has_track_circuit = feature.name in configured_tracks
            if not has_track_circuit and state != 1 and not was_occupied:
                self.route_bounds = self.route_bounds.united(_feature_rect(feature))
                continue
            if state == 1:
                boundary_text = "（首段允许占用）" if code == first_track_code else (
                    "（末段允许占用）" if code == last_track_code else "（中间走行区段）"
                )
                color, width, state_name = "#e03131", 6.2, "红光带/占用" + boundary_text
            elif state == 2:
                color, width = route_color, 5.4
                state_name = f"白光带/锁闭且空闲（{route_color_name}显示）"
            elif phase in ("before", "after"):
                self.route_bounds = self.route_bounds.united(_feature_rect(feature))
                continue
            elif was_occupied:
                color, width, state_name = "#62666b", 4.6, "已占用后出清"
            else:
                color, width = route_color, 5.4
                state_name = f"进路已建立、尚未占用（{route_color_name}显示）"
                if state != 2:
                    source = "由连续进路锁闭关系推断；原始轨道值=" + (str(state) if state is not None else "无")
            z = 12 if state == 1 else 11 if state == 2 else 10
            item = self.scene.addPath(_path(feature.parts), _pen(color, width))
            self._tag(item, feature)
            item.setToolTip(
                f"进路轨道电路  {feature.name}\n{feature.code}\n状态：{state_name}"
                f"\n显示时刻：{display_time}\n依据：{source}"
            )
            item.setZValue(z)
            self.route_items.append(item)
            self.route_bounds = self.route_bounds.united(_feature_rect(feature))
        approach_states: list[str] = []
        for code in approach_codes:
            if code in path_codes:
                continue
            feature = self.feature_by_code.get(code)
            if not feature:
                continue
            if not self._track_branch_is_active(code, display_time):
                continue
            state, source = self._track_state_at(code, display_time)
            state = self._displayed_track_state(code, state)
            was_occupied = self._track_was_occupied(code, open_time, display_time)
            if state == 1:
                color, width, state_name = "#e03131", 6.2, "接近区段占用"
            elif state == 2:
                color, width, state_name = "#20c760", 5.4, "接近区段锁闭且空闲"
            elif was_occupied:
                color, width, state_name = "#62666b", 4.8, "接近区段已出清"
            else:
                color, width, state_name = "#c7c9cc", 4.2, "接近区段空闲"
            item = self.scene.addPath(_path(feature.parts), _pen(color, width))
            self._tag(item, feature)
            item.setToolTip(
                f"始端信号外方接近区段  {feature.name}\n{feature.code}\n状态：{state_name}"
                f"\n显示时刻：{display_time}\n依据：{source}"
            )
            item.setZValue(13 if state == 1 else 9)
            self.route_items.append(item)
            self.route_bounds = self.route_bounds.united(_feature_rect(feature))
            approach_states.append(f"{feature.name}={state_name.replace('接近区段', '')}")
        for code, color, radius_factor in (
            (row.get("open_signal_code", ""), "#1971c2", 4.0),
            *[(x, "#15aabf", 3.5) for x in self._codes(row.get("via_signal_codes", ""))],
            *[(x, "#7048e8", 4.0) for x in self._codes(row.get("end_signal_codes", ""))],
        ):
            self._highlight_point(code, color, radius_factor)
        for code in self._codes(
            row.get("complete_required_switch_codes", "") or row.get("required_switch_codes", "")
        ):
            self._highlight_point(code, "#f59f00", 4.5)
        self.fit_route_button.setEnabled(not self.route_bounds.isNull())
        signal_chain = row.get("complete_signal_chain", "") or row.get("signal_chain", "") or "→".join(
            [x for x in [row.get("open_signal", ""), row.get("via_signals", "").replace(",", "→"),
                         row.get("end_signals", "").replace(",", "→")] if x]
        )
        phase_name = (
            "当前进路帧" if display_time == reference_time
            else "前一帧回放" if display_time < reference_time
            else "后一帧回放"
        )
        segment_count = row.get("complete_route_segment_count", "")
        group_count = row.get("complete_route_group_signal_count", "") or row.get("route_group_signal_count", "")
        full_count = group_count if int(segment_count or 1) > 1 else row.get("route_full_open_signal_count", "")
        count_text = f"  最全时信号 {full_count}/{group_count}" if full_count and group_count else ""
        segment_text = f"  基本进路 {segment_count}段" if int(segment_count or 1) > 1 else ""
        approach_text = "  始端外方 " + "、".join(approach_states) if approach_states else ""
        self.info.setText(
            f"进路 {row.get('route_id', '')}　信号链 {signal_chain or '未确定'}　"
            f"{row.get('route_kind', '')} / 可信度{row.get('confidence', '')}　{phase_name}{count_text}{segment_text}　状态时刻 {display_time}"
            f"　首段/末段允许占用{approach_text}"
        )
        self.fit_route()

    def _highlight_point(self, code: str, color: str, factor: float) -> None:
        feature = self.feature_by_code.get(code)
        if not feature or not feature.parts or not feature.parts[0]:
            return
        x, y = feature.parts[0][0]
        radius = 2.5 * factor
        if feature.feature_type == "信号机":
            radius *= 2.0  # 高亮环保持包围半径 12 的 Canvas 灯头。
            parents = [item for item in self.items_by_code.get(code, []) if item.scene() is self.scene]
            parent = parents[0] if parents else None
            item = QGraphicsEllipseItem(-radius, -radius, radius * 2, radius * 2, parent)
            head_x, head_y = self._signal_head_offset(feature)
            item.setPos(head_x, head_y)
            if parent is None:
                item.setPos(x, y)
                item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
                self.scene.addItem(item)
        elif feature.feature_type == "道岔":
            state, source = self._switch_state_at(
                code, self.current_frame_time or self.station_signal_frame_time
            )
            if state in (2, 3, 4):
                item = self._add_switch_position(feature, state, source)
            else:
                item = self.scene.addEllipse(-radius, -radius, radius * 2, radius * 2)
                item.setPos(x, y)
                item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        else:
            item = self.scene.addEllipse(-radius, -radius, radius * 2, radius * 2)
            item.setPos(x, y)
            item.setFlag(QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations, True)
        if feature.feature_type != "道岔" or state not in (2, 3, 4):
            item.setPen(_pen(color, 2.8))
            item.setBrush(QBrush(QColor(255, 255, 255, 35)))
        self._tag(item, feature)
        item.setZValue(15)
        self.route_items.append(item)
        point_rect = QRectF(x, y, 0.0000001, 0.0000001)
        self.route_bounds = self.route_bounds.united(point_rect)

    def fit_station(self) -> None:
        rect = self.scene.sceneRect()
        if not rect.isNull():
            self.view.fitInView(rect, Qt.AspectRatioMode.KeepAspectRatio)
            self.station_view_scale = self.view.transform().m11()
            self._update_label_visibility()

    def fit_route(self) -> None:
        if not self.route_bounds.isNull():
            station_span = max(self.scene.sceneRect().width(), self.scene.sceneRect().height(), 0.0001)
            pad = max(self.route_bounds.width(), self.route_bounds.height(), station_span / 200) * 0.25
            self.view.fitInView(self.route_bounds.adjusted(-pad, -pad, pad, pad), Qt.AspectRatioMode.KeepAspectRatio)
            self._update_label_visibility()

    def _update_label_visibility(self) -> None:
        zoom_percent = 0
        if self.station_view_scale:
            zoom_percent = round(self.view.transform().m11() / self.station_view_scale * 100)
            self.zoom_indicator.setText(f"缩放 {zoom_percent}%")
        visible = detail_labels_visible(zoom_percent, self.detail_label_zoom_threshold)
        for label in self.detail_labels:
            label.setVisible(visible)
        self._update_switch_indicator_scales()
        self._update_signal_scales()
