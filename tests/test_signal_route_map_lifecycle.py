import importlib.util
import sys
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
    def test_map_text_size_preserves_label_hierarchy(self):
        self.assertEqual(signal_route_map.graph_label_point_size(10, 50), 13)
        self.assertEqual(signal_route_map.graph_label_point_size(10, 96), 11)
        self.assertEqual(signal_route_map.graph_label_point_size(10, 3), 10)

    def test_detail_label_visibility_uses_configured_threshold(self):
        self.assertFalse(signal_route_map.detail_labels_visible(899, 900))
        self.assertTrue(signal_route_map.detail_labels_visible(900, 900))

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
