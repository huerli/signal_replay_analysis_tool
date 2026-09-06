import csv
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path


MODULE_PATH = (
    Path(__file__).resolve().parents[1]
    / "signal_replay&analysis_tool"
    / "signal_route_map.py"
)
SPEC = importlib.util.spec_from_file_location("signal_route_map", MODULE_PATH)
signal_route_map = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
sys.modules[SPEC.name] = signal_route_map
SPEC.loader.exec_module(signal_route_map)


class SignalRouteMapLifecycleTest(unittest.TestCase):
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

    def test_full_station_replay_uses_raw_signal_aspect_colors(self):
        colors = {
            value: signal_route_map.RouteMapPanel._signal_colors(value, raw_aspect=True)[0]
            for value in (1, 2, 3, 4)
        }

        self.assertEqual(colors, {
            1: "#e03131",
            2: "#20c760",
            3: "#f7f8fa",
            4: "#063cff",
        })

    def test_normalized_signal_state_does_not_guess_a_lamp_color(self):
        expected = ("#59616a", "#8a929c")

        self.assertEqual(signal_route_map.RouteMapPanel._signal_colors(3), expected)
        self.assertEqual(signal_route_map.RouteMapPanel._signal_colors(4), expected)

    def test_signal_geometry_uses_map_angle_and_installation_side(self):
        left_side = signal_route_map.MapFeature(
            "信号机", "signal-left", "D1", [[(0.0, 0.0)]],
            angle=0.0, direction=1, posi_side=1, function_type=5,
        )
        right_side = signal_route_map.MapFeature(
            "信号机", "signal-right", "D2", [[(0.0, 0.0)]],
            angle=0.0, direction=1, posi_side=2, function_type=2,
        )

        self.assertEqual(
            signal_route_map.RouteMapPanel._signal_head_offset(left_side),
            (12.0, 6.0),
        )
        self.assertEqual(
            signal_route_map.RouteMapPanel._signal_head_offset(right_side),
            (12.0, -6.0),
        )

    def test_single_signal_installation_side_rotates_with_map_angle(self):
        right_facing = signal_route_map.MapFeature(
            "信号机", "right-facing", "D1", [[(0.0, 0.0)]],
            angle=-90.0, direction=1, posi_side=1, function_type=5,
        )
        left_facing = signal_route_map.MapFeature(
            "信号机", "left-facing", "D2", [[(10.0, 0.0)]],
            angle=90.0, direction=2, posi_side=1, function_type=5,
        )

        right_x, right_y = signal_route_map.RouteMapPanel._signal_head_offset(right_facing)
        left_x, left_y = signal_route_map.RouteMapPanel._signal_head_offset(left_facing)

        self.assertGreater(right_x, 0.0)
        self.assertLess(right_y, 0.0)
        self.assertLess(left_x, 0.0)
        self.assertGreater(left_y, 0.0)

    def test_single_signal_does_not_receive_a_shared_mast_vector(self):
        signal = signal_route_map.MapFeature(
            "信号机", "single", "D1", [[(0.0, 0.0)]],
            angle=-90.0, direction=1, posi_side=1, function_type=5,
        )

        vectors = signal_route_map.RouteMapPanel._signal_group_mast_vectors([signal])

        self.assertNotIn(signal.code, vectors)

    def test_boundary_signal_uses_map_angle_without_extra_rotation(self):
        boundary_signal = signal_route_map.MapFeature(
            "信号机", "boundary", "X", [[(0.0, 0.0)]],
            angle=-90.0, direction=3, posi_side=2, function_type=1,
        )

        vx, vy = signal_route_map.RouteMapPanel._signal_vector(boundary_signal)

        self.assertAlmostEqual(vx, 0.0)
        self.assertAlmostEqual(vy, -1.0)

    def test_known_bad_map_signal_keeps_its_explicit_direction_correction(self):
        corrected_signal = signal_route_map.MapFeature(
            "信号机", "0923483080300001", "D24", [[(0.0, 0.0)]],
            angle=90.0, direction=2, posi_side=2, function_type=5,
        )

        vx, vy = signal_route_map.RouteMapPanel._signal_vector(corrected_signal)

        self.assertAlmostEqual(vx, 0.0)
        self.assertAlmostEqual(vy, -1.0)

    def test_opposing_signal_pairs_keep_heads_on_the_map_installation_side(self):
        upper_pair = (
            signal_route_map.MapFeature(
                "信号机", "XBA", "XBA", [[(0.0, 0.0)]],
                angle=-90.0, direction=3, posi_side=1, function_type=1,
            ),
            signal_route_map.MapFeature(
                "信号机", "SZA", "SZA", [[(0.0, 0.0)]],
                angle=90.0, direction=2, posi_side=2, function_type=2,
            ),
        )
        lower_pair = (
            signal_route_map.MapFeature(
                "信号机", "XBB", "XBB", [[(0.0, 100.0)]],
                angle=-90.0, direction=3, posi_side=2, function_type=1,
            ),
            signal_route_map.MapFeature(
                "信号机", "SZB", "SZB", [[(0.0, 100.0)]],
                angle=90.0, direction=2, posi_side=1, function_type=2,
            ),
        )

        vectors = signal_route_map.RouteMapPanel._signal_group_mast_vectors(
            [*upper_pair, *lower_pair]
        )
        upper_offsets = [
            signal_route_map.RouteMapPanel._signal_head_offset(
                feature, mast_vector=vectors[feature.code]
            )
            for feature in upper_pair
        ]
        lower_offsets = [
            signal_route_map.RouteMapPanel._signal_head_offset(
                feature, mast_vector=vectors[feature.code]
            )
            for feature in lower_pair
        ]

        self.assertTrue(all(y < 0 for _, y in upper_offsets))
        self.assertLess(upper_offsets[0][0], 0)
        self.assertGreater(upper_offsets[1][0], 0)
        self.assertTrue(all(y > 0 for _, y in lower_offsets))
        self.assertGreater(lower_offsets[0][0], 0)
        self.assertLess(lower_offsets[1][0], 0)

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
