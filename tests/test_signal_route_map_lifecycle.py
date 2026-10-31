import csv
import importlib.util
import json
import sqlite3
import struct
import sys
import tempfile
import unittest
from pathlib import Path


MODULE_PATH = (
    Path(__file__).resolve().parents[1]

    / "signal_route_map.py"
)
SPEC = importlib.util.spec_from_file_location("signal_route_map", MODULE_PATH)
signal_route_map = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
sys.modules[SPEC.name] = signal_route_map
SPEC.loader.exec_module(signal_route_map)


class SignalRouteMapLifecycleTest(unittest.TestCase):
    def test_turnout_occupancy_colors_complete_connected_track_section(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.track_switch_requirements_by_code = {
            "normal": {"switch": 2}, "reverse": {"switch": 3},
            "shared": {"switch": 2, "other": 2},
        }
        tracks = {"plain": 2, "normal": 0}
        result = panel._with_switch_section_states(tracks, {"switch": 1, "other": 2})
        self.assertEqual(result, {"plain": 2, "normal": 0, "reverse": 1, "shared": 1})
        self.assertEqual(tracks, {"plain": 2, "normal": 0})
        self.assertEqual(panel._with_switch_section_states(tracks, {}), tracks)
        self.assertEqual(panel._with_switch_section_states({"normal": 1}, {"switch": 2})["normal"], 1)

    def test_raw_digit_synthetic_yard_resolves_unique_map_names_only(self):
        features = [
            signal_route_map.MapFeature("信号机", "1626447030300001", "D1", []),
            signal_route_map.MapFeature("信号机", "1626447010300002", "D2", []),
            signal_route_map.MapFeature("信号机", "1626447030300002", "D2", []),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "frames.csv"
            with path.open("w", encoding="utf-8", newline="") as stream:
                writer = csv.DictWriter(stream, fieldnames=[
                    "time", "station_code", "source_kind", "signal_value_map"])
                writer.writeheader()
                for time, kind in (("1", "raw_interop"), ("2", "api")):
                    writer.writerow(dict(time=time, station_code="162644700",
                        source_kind=kind, signal_value_map=json.dumps({"D1": 3, "D2": 1})))
            frames, _ = signal_route_map.prepare_frame_state_maps(
                path, {f.code: f for f in features})
        raw = frames["1626447"]["1"]["signal_value_map"]
        self.assertEqual(raw[features[0].code], 3)
        self.assertEqual(raw["162644700|D2"], 1)
        self.assertNotIn(features[1].code, raw)
        self.assertNotIn(features[2].code, raw)
        # API data still requires the exact yard; it cannot bind to yard 03.
        self.assertEqual(frames["1626447"]["2"]["signal_value_map"]["162644700|D1"], 3)


    def test_snapshot_name_resolution_caches_missing_names_and_keeps_yards_separate(self):
        class CountingFeatures(dict):
            scans = 0

            def items(self):
                self.scans += 1
                return super().items()

        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        signal_a = signal_route_map.MapFeature("信号机", "0923021010300001", "D1", [])
        signal_b = signal_route_map.MapFeature("信号机", "0923021040300001", "D1", [])
        switch = signal_route_map.MapFeature("道岔", "0923021010200001", "D1", [])
        panel.feature_by_code = CountingFeatures({
            feature.code: feature for feature in (signal_a, signal_b, switch)
        })
        values = {"092302101|D1": 1, "092302104|D1": 2, "missing": 4}
        expected = {signal_a.code: 1, signal_b.code: 2, "missing": 4}

        for _ in range(100):
            self.assertEqual(panel._snapshot_states_by_code("0923021", values, "信号机"), expected)
        self.assertEqual(panel.feature_by_code.scans, 3)
        self.assertEqual(panel._snapshot_states_by_code(
            "0923021", {"092302101|D1": 3}, "道岔"
        ), {switch.code: 3})
        self.assertEqual(panel._snapshot_states_by_code(
            "0923021", {"D1": 2}, "信号机"
        ), {signal_a.code: 2, signal_b.code: 2})

        # Replacing a loaded station map must invalidate negative cache entries.
        newly_mapped = signal_route_map.MapFeature("信号机", "0923021010300002", "missing", [])
        panel.feature_by_code = {newly_mapped.code: newly_mapped}
        self.assertEqual(panel._snapshot_states_by_code(
            "0923021", {"missing": 4}, "信号机"
        ), {newly_mapped.code: 4})

    def test_preparing_missing_snapshots_requires_no_panel_and_clears_applied_state(self):
        with tempfile.TemporaryDirectory() as directory:
            prepared = signal_route_map.prepare_frame_state_maps(Path(directory) / "missing.csv", {})
        self.assertEqual(prepared, ({}, set()))
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.frame_state_maps_by_station = {"old": {}}
        panel.no_white_band_station_codes = {"old"}
        panel.station_raw_signal_times_cache = {"old": ["time"]}
        updates = []
        panel._update_station_signal_play_button = lambda: updates.append(True)
        panel.apply_frame_state_maps(prepared)
        self.assertEqual(panel.frame_state_maps_by_station, {})
        self.assertEqual(panel.no_white_band_station_codes, set())
        self.assertEqual(panel.station_raw_signal_times_cache, {})
        self.assertEqual(updates, [True])

    def test_feature_focus_keeps_surrounding_station_context(self):
        target = signal_route_map.feature_focus_rect(
            signal_route_map.QRectF(0, 0, 1000, 500),
            signal_route_map.QRectF(500, 250, 0, 0),
            signal_route_map.QPointF(500, 250),
            2.0,
        )

        self.assertAlmostEqual(target.width() / target.height(), 2.0)
        self.assertGreaterEqual(target.width(), 120.0)
        self.assertGreaterEqual(target.height(), 60.0)
        self.assertTrue(target.contains(signal_route_map.QPointF(500, 250)))

    def test_full_station_replay_phase_buttons_navigate_station_frames(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        frame_times = [
            "2026-09-06 10:00:00.000",
            "2026-09-06 10:00:02.000",
            "2026-09-06 10:00:05.000",
        ]
        panel.station_signal_mode = True
        panel.station_code = "0922931"
        panel.station_signal_frame_time = frame_times[1]
        panel.current_route_row = {}
        panel.stop_playback = lambda: None
        panel.stop_station_signal_playback = lambda exit_mode=False: None
        panel._station_signal_change_times = lambda _code: frame_times
        rendered = []
        panel._show_station_signal_frame = rendered.append

        panel.navigate_route_phase("before")
        panel.navigate_route_phase("after")
        panel.navigate_route_phase("after")
        panel.navigate_route_phase("after")
        panel.navigate_route_phase("full")

        self.assertEqual(rendered, [
            frame_times[0], frame_times[1], frame_times[2], frame_times[2], frame_times[2],
        ])
        self.assertEqual(panel.station_signal_frame_time, frame_times[2])
        self.assertTrue(panel.station_signal_mode)

    def test_locomotive_depot_value_two_is_clear_not_a_white_band(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.no_white_band_station_codes = {"092302104"}

        self.assertEqual(panel._displayed_track_state("0923021041200001", 2), 0)
        self.assertEqual(panel._displayed_track_state("0923021041200001", 1), 1)
        self.assertEqual(panel._displayed_track_state("0923021011200001", 2), 2)

    def test_switch_position_follows_normal_and_reverse_track_geometry(self):
        switch = signal_route_map.MapFeature(
            "道岔", "switch-1", "1", [[(0.0, 0.0)]]
        )
        tracks = [
            signal_route_map.MapFeature("轨道", "left", "", [[(0.0, 0.0), (-10.0, 0.0)]]),
            signal_route_map.MapFeature("轨道", "right", "", [[(0.0, 0.0), (10.0, 0.0)]]),
            signal_route_map.MapFeature("轨道", "branch", "", [[(0.0, 0.0), (10.0, 10.0)]]),
        ]

        vectors = signal_route_map.RouteMapPanel._switch_leg_vectors([switch], tracks)[switch.code]
        normal = signal_route_map.RouteMapPanel._switch_state_points(vectors, 2)
        reverse = signal_route_map.RouteMapPanel._switch_state_points(vectors, 3)

        self.assertAlmostEqual(normal[0][1], 0.0)
        self.assertAlmostEqual(normal[-1][1], 0.0)
        self.assertLess(normal[0][0] * normal[-1][0], 0.0)
        self.assertLess(reverse[0][0], 0.0)
        self.assertGreater(reverse[-1][0], 0.0)
        self.assertGreater(reverse[-1][1], 0.0)
        self.assertAlmostEqual(
            max((x * x + y * y) ** 0.5 for x, y in normal),
            signal_route_map.SWITCH_INDICATOR_LENGTH,
        )

    def test_station_loader_preserves_native_switch_legs_survey_status_and_categories(self):
        point = struct.pack("<BIdd", 1, 1, 10.0, 20.0)
        line = struct.pack("<BII4d", 1, 2, 2, 10.0, 20.0, 40.0, 35.0)
        station = "092302101"
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "station.map"
            with sqlite3.connect(path) as conn:
                conn.execute("CREATE TABLE t_station(code TEXT,name TEXT,yard_code TEXT)")
                conn.execute("INSERT INTO t_station VALUES(?,?,?)", (station, "测试站", "00"))
                for kind in ("track", "track_circuit", "signal", "switch", "insulation"):
                    conn.execute(f"CREATE TABLE t_{kind}_graph(code TEXT,geom BLOB,angle REAL)")
                    conn.execute(f"CREATE TABLE t_{kind}_comm("
                                 "code TEXT,name TEXT,stcode TEXT,direction INT,posi_side INT,"
                                 "function_type INT,install_type INT,attach INT,category INT)")
                conn.execute("CREATE TABLE t_track_geom(code TEXT)")
                conn.execute("CREATE TABLE t_switch_loc("
                             "id INT,s_code TEXT,location TEXT,geom BLOB,stcode TEXT)")
                conn.execute("CREATE TABLE t_label_graph("
                             "name TEXT,stcode TEXT,category INT,lblcode TEXT,code TEXT,angle REAL,geom BLOB)")
                for code in ("surveyed", "unsurveyed"):
                    conn.execute("INSERT INTO t_track_graph VALUES(?,?,0)", (code, line))
                    conn.execute("INSERT INTO t_track_comm(code,name,stcode) VALUES(?,?,?)",
                                 (code, code, station))
                conn.execute("INSERT INTO t_track_geom VALUES('surveyed')")
                conn.execute("INSERT INTO t_switch_loc VALUES(?,?,?,?,?)",
                             (7, "switch", "3", line, station))
                conn.execute("INSERT INTO t_switch_loc VALUES(?,?,?,?,?)",
                             (8, "other-switch", "2", line, "999999901"))
                conn.execute("INSERT INTO t_insulation_graph VALUES(?,?,0)", ("joint", point))
                conn.execute("INSERT INTO t_insulation_comm(code,name,stcode,category) VALUES(?,?,?,?)",
                             ("joint", "绝缘", station, 2))
                conn.execute("INSERT INTO t_label_graph VALUES(?,?,?,?,?,?,?)",
                             ("hidden", station, 2, "switch", "label", 0, point))
            name, features = signal_route_map.load_station_features(str(path), station)
        self.assertEqual(name, "测试站")
        self.assertEqual({f.code: f.is_surveying for f in features["轨道"]},
                         {"surveyed": True, "unsurveyed": False})
        self.assertEqual(len(features["道岔股道"]), 1)
        leg = features["道岔股道"][0]
        self.assertEqual((leg.code, leg.source_code, leg.location), ("7", "switch", "3"))
        self.assertEqual(leg.parts, [[(10.0, -20.0), (40.0, -35.0)]])
        self.assertEqual(features["绝缘节"][0].category, 2)
        self.assertEqual(features["标签"], [])

    def test_track_occupancy_does_not_recolor_switch_position(self):
        from PySide6.QtWidgets import QApplication
        app = QApplication.instance() or QApplication([])
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.scene = signal_route_map.QGraphicsScene()
        panel.station_code = "169922400"
        panel._current_zoom_percent = lambda: 100.0
        panel.station_signal_frame_time = "now"
        panel.current_frame_time = "now"
        code = "169922400-switch"
        switch = signal_route_map.MapFeature("道岔", code, "1", [[(0.0, 0.0)]])
        panel.feature_by_code = {code: switch}
        panel.switch_leg_vectors_by_code = {code: [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0)]}
        panel.track_switch_requirements_by_code = {}
        panel.frame_state_maps_by_station = {"1699224": {"now": {}}}
        panel._snapshot_states_by_code = lambda station, values, kind: values
        for state, color in ((2, "#99ff33"), (3, "#ffa500")):
            for occupancy in (1, 2):
                with self.subTest(state=state, occupancy=occupancy):
                    panel._frame_state_maps_at = lambda *args: {
                        "switch_value_map": {code: state}, "switch_occupy_map": {code: occupancy}}
                    panel.station_state_items = []
                    panel._render_station_switch_states("now")
                    item = panel.station_state_items[0]
                    self.assertEqual(item.pen().color().name(), color)
                    self.assertGreater(item.zValue(), 12)
                    self.assertIn("红光带" if occupancy == 1 else "白光带", item.toolTip())
                    panel.scene.clear()
        app.processEvents()

    def test_native_switch_rendering_selects_actual_common_and_active_legs(self):
        from PySide6.QtWidgets import QApplication
        app = QApplication.instance() or QApplication([])
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.scene = signal_route_map.QGraphicsScene()
        panel.station_signal_frame_time = ""
        panel.current_frame_time = ""
        switch = signal_route_map.MapFeature("道岔", "switch", "1", [[(100.0, 200.0)]])
        legs = [
            signal_route_map.MapFeature("道岔股道", str(index), "", [points],
                                        source_code="switch", location=str(index))
            for index, points in (
                (1, [(100.0, 200.0), (70.0, 200.0)]),
                (2, [(100.0, 200.0), (140.0, 200.0)]),
                (3, [(100.0, 200.0), (140.0, 235.0)]),
            )
        ]
        panel.switch_paths_by_code = {"switch": legs}
        for state, expected_color, expected_bottom in (
            (2, "#99ff33", 200.0), (3, "#ffa500", 235.0), (4, "#000000", 235.0),
            (-1, "#808080", 200.0),
        ):
            with self.subTest(state=state):
                item = panel._add_switch_position(switch, state, "test")
                self.assertEqual(item.data(4), "map_geometry")
                self.assertEqual(item.pen().color().name(), expected_color)
                self.assertEqual(item.pos(), signal_route_map.QPointF(0, 0))
                self.assertEqual(item.scale(), 1.0)
                self.assertFalse(item.flags() & signal_route_map.QGraphicsItem.GraphicsItemFlag.ItemIgnoresTransformations)
                self.assertEqual(item.path().boundingRect(),
                                 signal_route_map.QRectF(70, 200, 70, expected_bottom - 200))
        panel.scene.clear()
        app.processEvents()

    def test_frame_snapshots_merge_yards_and_carry_other_yards_forward(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        signal_a = signal_route_map.MapFeature(
            "信号机", "0923021010300001", "D1", [[(0.0, 0.0)]]
        )
        signal_b = signal_route_map.MapFeature(
            "信号机", "0923021040300001", "D1", [[(10.0, 0.0)]]
        )
        track_a = signal_route_map.MapFeature(
            "轨道电路", "0923021011200001", "1G", [[(0.0, 0.0), (5.0, 0.0)]]
        )
        track_b = signal_route_map.MapFeature(
            "轨道电路", "0923021041200001", "1G", [[(10.0, 0.0), (15.0, 0.0)]]
        )
        panel.feature_by_code = {
            feature.code: feature for feature in (signal_a, signal_b, track_a, track_b)
        }
        panel.frame_state_maps_by_station = {}
        panel.no_white_band_station_codes = set()
        panel._update_station_signal_play_button = lambda: None
        fieldnames = [
            "time", "station_code", "station_name", "source_kind",
            "signal_value_map", "switch_value_map", "rail_value_map",
            "switch_occupy_map",
        ]
        rows = [
            ("2026-08-15 13:00:01.000", "092302101", 1, 1),
            ("2026-08-15 13:00:01.000", "092302104", 2, 2),
            ("2026-08-15 13:00:05.000", "092302101", 3, 0),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "frame_state_maps.csv"
            with path.open("w", encoding="utf-8", newline="") as fh:
                writer = csv.DictWriter(fh, fieldnames=fieldnames)
                writer.writeheader()
                for time_text, station, signal_value, rail_value in rows:
                    writer.writerow({
                        "time": time_text,
                        "station_code": station,
                        "station_name": "测试机务段" if station == "092302104" else "测试I场",
                        "source_kind": "tdcs",
                        "signal_value_map": json.dumps({"D1": signal_value}),
                        "switch_value_map": "{}",
                        "rail_value_map": json.dumps({"1G": rail_value}),
                        "switch_occupy_map": "{}",
                    })
            panel.load_frame_state_maps(path)

        first = panel.frame_state_maps_by_station["0923021"]["2026-08-15 13:00:01.000"]
        later = panel.frame_state_maps_by_station["0923021"]["2026-08-15 13:00:05.000"]
        self.assertEqual(first["signal_value_map"], {
            signal_a.code: 1,
            signal_b.code: 2,
        })
        self.assertEqual(later["signal_value_map"], {
            signal_a.code: 3,
            signal_b.code: 2,
        })
        self.assertEqual(later["rail_value_map"], {
            track_a.code: 0,
            track_b.code: 2,
        })
        self.assertEqual(panel.no_white_band_station_codes, {"092302104"})

    def test_raw_interop_snapshots_keep_configured_white_track_state(self):
        feature = signal_route_map.MapFeature(
            "轨道电路", "1626447031200001", "1DG",
            [[(0.0, 0.0), (5.0, 0.0)]],
        )
        fieldnames = [
            "time", "station_code", "station_name", "source_kind",
            "signal_value_map", "switch_value_map", "rail_value_map",
            "switch_occupy_map",
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "frame_state_maps.csv"
            with path.open("w", encoding="utf-8", newline="") as fh:
                writer = csv.DictWriter(fh, fieldnames=fieldnames)
                writer.writeheader()
                writer.writerow({
                    "time": "2026-10-20 09:23:02.000",
                    "station_code": "162644703",
                    "station_name": "太原机务段（南区）",
                    "source_kind": "raw_interop",
                    "signal_value_map": "{}",
                    "switch_value_map": "{}",
                    "rail_value_map": json.dumps({"1DG": 2}),
                    "switch_occupy_map": "{}",
                })
            prepared, no_white_band = signal_route_map.prepare_frame_state_maps(
                path, {feature.code: feature},
            )

        self.assertEqual(no_white_band, set())
        frame = prepared["1626447"]["2026-10-20 09:23:02.000"]
        self.assertEqual(frame["rail_value_map"], {feature.code: 2})

    def test_trackpad_pixel_delta_produces_small_continuous_zoom_steps(self):
        zoom_in = signal_route_map.wheel_zoom_factor(6, 120)
        zoom_out = signal_route_map.wheel_zoom_factor(-6, -120)

        self.assertGreater(zoom_in, 1.0)
        self.assertLess(zoom_in, 1.02)
        self.assertAlmostEqual(zoom_in * zoom_out, 1.0)

    def test_mouse_wheel_keeps_one_notch_zoom_step(self):
        self.assertAlmostEqual(
            signal_route_map.wheel_zoom_factor(0, 120),
            1.18,
        )
        self.assertAlmostEqual(
            signal_route_map.wheel_zoom_factor(0, -120),
            1 / 1.18,
        )

    def test_zero_or_horizontal_wheel_delta_does_not_zoom(self):
        self.assertIsNone(signal_route_map.wheel_zoom_factor(0, 0))

    def test_map_text_size_preserves_label_hierarchy(self):
        self.assertEqual(signal_route_map.graph_label_point_size(10, 50), 13)
        self.assertEqual(signal_route_map.graph_label_point_size(10, 96), 11)
        self.assertEqual(signal_route_map.graph_label_point_size(10, 3), 10)

    def test_detail_label_visibility_uses_configured_threshold(self):
        self.assertFalse(signal_route_map.detail_labels_visible(899, 900))
        self.assertTrue(signal_route_map.detail_labels_visible(900, 900))

    def test_signal_icons_grow_slower_than_map_and_stop_before_obscuring_tracks(self):
        scale = signal_route_map.signal_icon_scale
        self.assertGreaterEqual(36 * scale(100), 9)  # Readable lamp at whole-station fit.
        self.assertGreater(scale(200), scale(100))
        self.assertLess(scale(200) / scale(100), 2)
        self.assertEqual(scale(10000), scale(400))
        self.assertLessEqual(36 * scale(400), 16)  # Keep the lamp clear of nearby rails.

    def test_switch_indicator_shrinks_in_whole_station_view(self):
        self.assertEqual(
            signal_route_map.switch_indicator_scale(100),
            signal_route_map.SWITCH_INDICATOR_MIN_SCALE,
        )
        self.assertEqual(
            signal_route_map.switch_indicator_scale(300),
            signal_route_map.SWITCH_INDICATOR_MIN_SCALE,
        )
        self.assertAlmostEqual(signal_route_map.switch_indicator_scale(600), 0.5)
        self.assertEqual(signal_route_map.switch_indicator_scale(1200), 1.0)

    def test_cycle_end_ignores_later_reopen(self):
        events = [
            ("2026-08-15 13:00:05.000", 3, 4),
            ("2026-08-15 13:00:20.000", 4, 3),
            ("2026-08-15 13:00:30.000", 3, 4),
        ]

        cycle_end = signal_route_map.RouteMapPanel._device_cycle_end_time(
            events, "2026-08-15 13:00:10.000", {3}, 4
        )

        self.assertEqual(cycle_end, "2026-08-15 13:00:20.000")

    def test_route_change_times_exclude_relock_and_reopen(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {
            "signal": [
                ("2026-08-15 13:00:10.000", 3, 4),
                ("2026-08-15 13:00:20.000", 4, 3),
                ("2026-08-15 13:00:30.000", 3, 4),
            ]
        }
        panel.track_events_by_code = {
            "track": [
                ("2026-08-15 13:00:05.000", 2, 0),
                ("2026-08-15 13:00:15.000", 1, 2),
                ("2026-08-15 13:00:25.000", 0, 1),
                ("2026-08-15 13:00:35.000", 2, 0),
            ]
        }
        row = {
            "open_signal_code": "signal",
            "complete_signal_chain_codes": "signal",
            "complete_track_circuit_codes": "track",
            "complete_route_set_start_time": "2026-08-15 13:00:05.000",
            "complete_route_full_open_time": "2026-08-15 13:00:10.000",
            "complete_route_end_time": "2026-08-15 13:00:50.000",
        }

        times = panel._route_change_times(row)

        self.assertIn("2026-08-15 13:00:20.000", times)
        self.assertIn("2026-08-15 13:00:25.000", times)
        self.assertNotIn("2026-08-15 13:00:30.000", times)
        self.assertNotIn("2026-08-15 13:00:35.000", times)
        self.assertEqual(times[-1], "2026-08-15 13:00:50.000")

    def test_route_change_times_exclude_terminal_signal_reopen(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {
            "terminal": [
                ("2026-08-15 16:00:00.000", 4, None),
                ("2026-08-15 16:24:02.619", 3, 4),
            ]
        }
        panel.track_events_by_code = {}
        row = {
            "complete_signal_chain_codes": "terminal",
            "complete_end_signal_codes": "terminal",
            "complete_route_set_start_time": "2026-08-15 16:17:58.270",
            "complete_route_full_open_time": "2026-08-15 16:18:07.576",
            "complete_route_end_time": "2026-08-15 16:26:47.071",
        }

        times = panel._route_change_times(row)

        self.assertNotIn("2026-08-15 16:24:02.619", times)

    def test_route_terminal_stays_closed_when_later_route_opens_it(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {
            "terminal": [
                ("2026-08-15 16:00:00.000", 4, None),
                ("2026-08-15 16:24:02.619", 3, 4),
            ],
            "unknown-terminal": [],
        }

        closed_codes = panel._closed_terminal_codes_at(
            {"terminal", "unknown-terminal"}, "2026-08-15 16:18:07.576"
        )

        self.assertEqual(closed_codes, {"terminal"})

    def test_station_signal_change_times_only_include_selected_station(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {
            "0923021010300001": [
                ("2026-08-15 13:00:01.000", 4, None),
                ("2026-08-15 13:00:09.000", 3, 4),
            ],
            "0923021010300002": [
                ("2026-08-15 13:00:01.000", 4, None),
                ("2026-08-15 13:00:15.000", 3, 4),
            ],
            "0923483010300001": [
                ("2026-08-15 13:00:05.000", 3, 4),
            ],
        }

        times = panel._station_signal_change_times("0923021")

        self.assertEqual(times, [
            "2026-08-15 13:00:01.000",
            "2026-08-15 13:00:09.000",
            "2026-08-15 13:00:15.000",
        ])

    def test_station_signal_changes_merge_same_timestamp(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {
            "0923021010300001": [("2026-08-15 13:00:09.000", 3, 4)],
            "0923021010300002": [("2026-08-15 13:00:09.000", 4, 3)],
        }

        changes = panel._station_signal_changes_at("0923021", "2026-08-15 13:00:09.000")

        self.assertEqual(changes, [
            ("0923021010300001", 3),
            ("0923021010300002", 4),
        ])

    def test_full_station_replay_uses_reference_raw_aspect_colors(self):
        shunting = signal_route_map.MapFeature(
            "信号机", "D1", "D1", [], function_type=5,
        )
        for value, expected in {
            1: "#ff0000", 2: "#99ff33", 3: "#ffffff", 4: "#0000ff",
        }.items():
            with self.subTest(value=value):
                self.assertEqual(
                    signal_route_map.RouteMapPanel._signal_colors(
                        value, raw_aspect=True, feature=shunting,
                    ), (expected, expected),
                )

    def test_blue_aspect_respects_signal_function_and_attachment(self):
        for function_type, attach, expected in (
            (5, 0, "#0000ff"), (5, 1, "#ff0000"), (2, 0, "#ff0000"),
        ):
            feature = signal_route_map.MapFeature(
                "信号机", "signal", "", [], function_type=function_type, attach=attach,
            )
            with self.subTest(function_type=function_type, attach=attach):
                self.assertEqual(signal_route_map.RouteMapPanel._signal_colors(
                    4, raw_aspect=True, feature=feature,
                ), (expected, expected))

    def test_extended_lamp_colors_are_renderable(self):
        for value in range(5, 15):
            fill, border = signal_route_map.RouteMapPanel._signal_colors(value, raw_aspect=True)
            self.assertNotEqual(fill, 'transparent')
            self.assertEqual(fill, border)

    def test_unknown_and_normalized_states_keep_transparent_lamp_and_base_border(self):
        for value, raw in ((3, False), (4, False), (0, True), (99, True), (None, True)):
            with self.subTest(value=value, raw=raw):
                self.assertEqual(signal_route_map.RouteMapPanel._signal_colors(
                    value, raw_aspect=raw,
                ), ("transparent", "#5578b6"))
        self.assertEqual(signal_route_map.RouteMapPanel._signal_colors(
            -1, raw_aspect=True,
        ), ("transparent", "#808080"))

    def test_signal_canvas_geometry_uses_installation_height_mirror_and_anchor(self):
        for side, installation, expected in (
            (1, 0, (44.0, 26.0)), (1, 1, (44.0, 46.0)),
            (2, 0, (-44.0, 26.0)), (2, 1, (-44.0, 46.0)),
        ):
            feature = signal_route_map.MapFeature(
                "信号机", "signal", "", [[(0.0, 0.0)]],
                angle=0.0, posi_side=side, install_type=installation,
            )
            with self.subTest(side=side, installation=installation):
                actual = signal_route_map.RouteMapPanel._signal_head_offset(feature)
                self.assertAlmostEqual(actual[0], expected[0])
                self.assertAlmostEqual(actual[1], expected[1])

    def test_signal_rotation_matches_clockwise_maplibre_side_offsets(self):
        for side, angle, expected in (
            (1, -90.0, (1.0, 0.0)), (1, 0.0, (0.0, 1.0)),
            (2, -90.0, (-1.0, 0.0)), (2, 0.0, (0.0, -1.0)),
            (2, 90.0, (1.0, 0.0)),
        ):
            feature = signal_route_map.MapFeature(
                "信号机", "signal", "", [], angle=angle, posi_side=side,
            )
            with self.subTest(side=side, angle=angle):
                actual = signal_route_map.RouteMapPanel._signal_vector(feature)
                self.assertAlmostEqual(actual[0], expected[0])
                self.assertAlmostEqual(actual[1], expected[1])

    def test_colocated_signals_keep_independent_orientation_and_ignore_code_corrections(self):
        # Same coordinates must not create a shared mast or overwrite either angle.
        cases = (
            ("XBA", 1, -90.0, 1, (26.0, -44.0)),
            ("SZA", 2, 90.0, 2, (-26.0, -44.0)),
            ("0923483080300001", 2, 90.0, 3, (-26.0, -44.0)),
        )
        for code, side, angle, direction, expected in cases:
            feature = signal_route_map.MapFeature(
                "信号机", code, code, [[(0.0, 0.0)]],
                angle=angle, direction=direction, posi_side=side,
            )
            with self.subTest(code=code):
                actual = signal_route_map.RouteMapPanel._signal_head_offset(feature)
                self.assertAlmostEqual(actual[0], expected[0])
                self.assertAlmostEqual(actual[1], expected[1])

    def test_raw_signal_aspect_changes_are_kept_as_replay_nodes(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {}
        panel.track_events_by_code = {}
        panel.switch_events_by_code = {}
        panel.frame_state_maps_by_station = {
            "0923021": {
                "2026-08-15 13:00:01.000": {"signal_value_map": {"D1": 1}},
                "2026-08-15 13:00:05.000": {"signal_value_map": {"D1": 4}},
                "2026-08-15 13:00:09.000": {"signal_value_map": {"D1": 4}},
                "2026-08-15 13:00:12.000": {"signal_value_map": {"D1": 2}},
            }
        }

        times = panel._station_signal_change_times("0923021")

        self.assertEqual(times, [
            "2026-08-15 13:00:01.000",
            "2026-08-15 13:00:05.000",
            "2026-08-15 13:00:12.000",
        ])

    def test_raw_replay_nodes_include_track_and_switch_changes(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {}
        panel.track_events_by_code = {}
        panel.switch_events_by_code = {}
        panel.frame_state_maps_by_station = {
            "0923021": {
                "2026-08-15 13:00:01.000": {
                    "signal_value_map": {"D1": 1},
                    "switch_value_map": {"1": 2},
                    "rail_value_map": {"1G": 0},
                },
                "2026-08-15 13:00:05.000": {
                    "signal_value_map": {"D1": 1},
                    "switch_value_map": {"1": 3},
                    "rail_value_map": {"1G": 0},
                },
                "2026-08-15 13:00:09.000": {
                    "signal_value_map": {"D1": 1},
                    "switch_value_map": {"1": 3},
                    "rail_value_map": {"1G": 1},
                },
            }
        }

        times = panel._station_signal_change_times("0923021")

        self.assertEqual(times, [
            "2026-08-15 13:00:01.000",
            "2026-08-15 13:00:05.000",
            "2026-08-15 13:00:09.000",
        ])

    def test_anomaly_rows_are_loaded_and_added_to_replay_nodes(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.station_code = "0923021"
        panel.signal_events_by_code = {}
        panel.track_events_by_code = {}
        panel.switch_events_by_code = {}
        panel.frame_state_maps_by_station = {
            "0923021": {
                "2026-08-15 13:00:01.000": {
                    "signal_value_map": {"D1": 1},
                    "switch_value_map": {},
                    "rail_value_map": {},
                },
            }
        }
        panel.anomaly_events_by_time = {}
        panel.station_change_times_cache = {}
        panel.station_raw_signal_times_cache = {}
        panel._update_station_signal_play_button = lambda: None
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "anomalies.csv"
            with path.open("w", encoding="utf-8", newline="") as fh:
                writer = csv.DictWriter(
                    fh,
                    fieldnames=[
                        "time", "station_code", "category", "object_name",
                        "source_ip", "source_port", "detail",
                    ],
                )
                writer.writeheader()
                writer.writerow({
                    "time": "2026-08-15 13:00:05.000",
                    "station_code": "092302101",
                    "category": "完整性编号断档",
                    "object_name": "完整性编号 12",
                    "source_ip": "10.72.137.19",
                    "source_port": "59974",
                    "detail": "缺 1 包",
                })
            panel.load_anomalies(path)

        self.assertEqual(len(panel.anomaly_events_by_time), 1)
        self.assertEqual(
            panel.anomaly_events_by_time["2026-08-15 13:00:05.000"][0]["source_ip"],
            "10.72.137.19",
        )
        self.assertEqual(
            panel._station_signal_change_times("0923021"),
            ["2026-08-15 13:00:01.000", "2026-08-15 13:00:05.000"],
        )

    def test_station_change_times_include_tracks_and_switches(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.signal_events_by_code = {
            "0923021010300001": [("2026-08-15 13:00:01.000", 4, None)],
        }
        panel.track_events_by_code = {
            "0923021011200001": [("2026-08-15 13:00:05.000", 1, 0)],
        }
        panel.switch_events_by_code = {
            "0923021010200001": [("2026-08-15 13:00:09.000", 3, 2)],
        }

        times = panel._station_signal_change_times("0923021")

        self.assertEqual(times, [
            "2026-08-15 13:00:01.000",
            "2026-08-15 13:00:05.000",
            "2026-08-15 13:00:09.000",
        ])

    def test_switch_requirements_decode_normal_and_reverse_positions(self):
        requirements = signal_route_map.RouteMapPanel._switch_requirements(
            "switch-normal,switch-reverse", "1,2,3,1"
        )

        self.assertEqual(requirements, {
            "switch-normal": 2,
            "switch-reverse": 3,
        })

    def test_track_branch_visibility_follows_switch_state(self):
        panel = signal_route_map.RouteMapPanel.__new__(signal_route_map.RouteMapPanel)
        panel.track_switch_requirements_by_code = {
            "normal-track": {"switch": 2},
            "reverse-track": {"switch": 3},
        }
        panel.switch_events_by_code = {
            "switch": [
                ("2026-08-15 13:00:01.000", 2, None),
                ("2026-08-15 13:00:05.000", 4, 2),
                ("2026-08-15 13:00:09.000", 3, 4),
            ],
        }

        self.assertTrue(panel._track_branch_is_active("normal-track", "2026-08-15 13:00:03.000"))
        self.assertFalse(panel._track_branch_is_active("reverse-track", "2026-08-15 13:00:03.000"))
        self.assertFalse(panel._track_branch_is_active("normal-track", "2026-08-15 13:00:06.000"))
        self.assertFalse(panel._track_branch_is_active("reverse-track", "2026-08-15 13:00:06.000"))
        self.assertFalse(panel._track_branch_is_active("normal-track", "2026-08-15 13:00:10.000"))
        self.assertTrue(panel._track_branch_is_active("reverse-track", "2026-08-15 13:00:10.000"))


if __name__ == "__main__":
    unittest.main()
