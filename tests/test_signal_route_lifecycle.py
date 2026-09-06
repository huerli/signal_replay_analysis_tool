import importlib.util
import sys
import unittest
from datetime import datetime
from pathlib import Path


MODULE_PATH = (
    Path(__file__).resolve().parents[1]
    / "signal_replay&analysis_tool"
    / "signal_route_extractor.py"
)
SPEC = importlib.util.spec_from_file_location("signal_route_extractor", MODULE_PATH)
signal_route_extractor = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
sys.modules[SPEC.name] = signal_route_extractor
SPEC.loader.exec_module(signal_route_extractor)


def moment(seconds: int) -> datetime:
    return datetime(2026, 8, 15, 13, 0, seconds)


class SignalRouteLifecycleTest(unittest.TestCase):
    def test_signal_aspects_use_only_the_raw_value_mapping(self):
        self.assertEqual(
            {
                value: signal_route_extractor.normalize_tdcs_signal_value(value)
                for value in (1, 2, 3, 4, 99)
            },
            {1: 4, 2: 3, 3: 3, 4: 4, 99: 0},
        )

    def test_initial_device_state_is_always_emitted(self):
        self.assertTrue(signal_route_extractor.should_emit_device_state(None, 2))
        self.assertTrue(signal_route_extractor.should_emit_device_state(None, 3))
        self.assertFalse(signal_route_extractor.should_emit_device_state(2, 2))

    def test_initial_track_occupancy_is_not_a_movement_transition(self):
        self.assertFalse(signal_route_extractor.is_track_occupancy_transition({
            "old_value": "", "new_value": 1,
        }))
        self.assertTrue(signal_route_extractor.is_track_occupancy_transition({
            "old_value": 0, "new_value": 1,
        }))

    def test_shunting_route_skips_opposing_signal_and_uses_facing_endpoint(self):
        topology = signal_route_extractor.StationTopology.__new__(
            signal_route_extractor.StationTopology
        )
        signal_names = {
            "start": "D1",
            "middle-1": "D11",
            "early-opposing": "D21",
            "middle-2": "D31",
            "opposing": "SⅤ",
            "facing-endpoint": "XⅤ",
        }
        topology.signal_name_by_code = signal_names
        topology.signal_function_type_by_name = {
            "D1": 5, "D11": 5, "D21": 5, "D31": 5, "SⅤ": 2, "XⅤ": 2,
        }
        topology.signal_direction_by_code = {
            "start": 1, "middle-1": 1, "early-opposing": 2,
            "middle-2": 1, "opposing": 2, "facing-endpoint": 1,
        }
        topology.nodes_by_signal_code = {"start": ["A"]}
        topology.signal_codes_by_node = {
            "A": ["start"],
            "B": ["middle-1"],
            "C": ["early-opposing"],
            "D": ["middle-2"],
            "E": ["opposing"],
            "F": ["facing-endpoint"],
        }
        topology.signal_role_by_node = {
            ("start", "A"): "up",
            ("middle-1", "B"): "up",
            ("early-opposing", "C"): "down",
            ("middle-2", "D"): "up",
            ("opposing", "E"): "down",
            ("facing-endpoint", "F"): "up",
        }
        topology.edges = [
            signal_route_extractor.Edge(f"track-{index}", left, right, f"T{index}")
            for index, (left, right) in enumerate(zip("ABCDE", "BCDEF"), 1)
        ]
        topology.adj = {
            "A": [0], "B": [0, 1], "C": [1, 2],
            "D": [2, 3], "E": [3, 4], "F": [4],
        }
        continuation_codes = {"middle-1", "middle-2"}
        signal_states = {
            "start": 3, "middle-1": 3, "early-opposing": 4,
            "middle-2": 3, "opposing": 4, "facing-endpoint": 4,
        }

        candidates = topology.candidates(
            "start", {}, 16, 50,
            continuation_codes, signal_states, True,
        )
        matching = [
            candidate for candidate in candidates
            if continuation_codes.issubset(set(candidate.passed_signal_codes))
        ]

        self.assertEqual(len(matching), 1)
        self.assertEqual(matching[0].end_signal_codes, ["facing-endpoint"])
        self.assertIn("track-5", matching[0].track_codes)

    def test_same_batch_signal_gap_is_not_configurable(self):
        destinations = {action.dest for action in signal_route_extractor.build_parser()._actions}

        self.assertNotIn("route_chain_gap", destinations)

    def test_later_same_signal_does_not_replace_started_train_route(self):
        row = {
            "evidence_times": (
                "2026-08-15 13:56:57.710,"
                "2026-08-15 14:00:47.222"
            )
        }

        started = signal_route_extractor.route_has_evidence_at_or_before(
            row, datetime(2026, 8, 15, 14, 0, 16, 813000)
        )

        self.assertTrue(started)

    def test_later_same_signal_can_replace_unstarted_attempt(self):
        row = {"evidence_times": "2026-08-15 14:00:47.222"}

        started = signal_route_extractor.route_has_evidence_at_or_before(
            row, datetime(2026, 8, 15, 14, 0, 16, 813000)
        )

        self.assertFalse(started)

    def test_later_route_does_not_truncate_started_shunting_route(self):
        row = {
            "route_mode": "调车",
            "evidence_times": (
                "2026-08-15 16:19:34.869,"
                "2026-08-15 16:21:14.277"
            ),
        }

        can_take_over = signal_route_extractor.later_route_can_take_over(
            row, datetime(2026, 8, 15, 16, 21, 47, 647000)
        )

        self.assertFalse(can_take_over)

    def test_different_shunting_start_does_not_truncate_unstarted_candidate(self):
        row = {
            "route_mode": "调车",
            "open_signal_code": "start-D49",
            "evidence_times": "",
        }

        can_take_over = signal_route_extractor.later_route_can_take_over(
            row, datetime(2026, 8, 18, 1, 4, 59, 648000), same_start_signal=False
        )

        self.assertFalse(can_take_over)

    def test_complete_route_rejects_non_overlapping_signal_lifecycles(self):
        upstream = {
            "open_time": "2026-08-21 22:34:03.000",
            "close_time": "2026-08-21 22:38:09.000",
        }
        stale_downstream = {
            "open_time": "2026-08-21 22:32:34.000",
            # The grouped route stays alive through D11, but its own S5D start
            # signal had already closed before the upstream route opened.
            "close_time": "2026-08-21 22:34:24.000",
            "_open_signal_close_time": "2026-08-21 22:33:05.000",
        }

        self.assertFalse(signal_route_extractor.route_signal_intervals_overlap(
            upstream, stale_downstream
        ))

    def test_complete_route_accepts_overlapping_signal_lifecycles(self):
        upstream = {
            "open_time": "2026-08-21 22:34:03.000",
            "close_time": "2026-08-21 22:38:09.000",
        }
        downstream = {
            "open_time": "2026-08-21 22:34:00.000",
            "close_time": "2026-08-21 22:35:00.000",
        }

        self.assertTrue(signal_route_extractor.route_signal_intervals_overlap(
            upstream, downstream
        ))

    def test_complete_route_rejects_downstream_evidence_from_earlier_train(self):
        upstream = {"evidence_times": "2026-08-21 22:35:21.000"}
        stale_downstream = {
            "evidence_times": (
                "2026-08-21 22:33:04.000,2026-08-21 22:34:56.000"
            )
        }

        self.assertFalse(signal_route_extractor.route_evidence_order_is_causal(
            upstream, stale_downstream
        ))

    def test_shunting_route_waits_for_preceding_tracks_to_clear(self):
        terminal_time = datetime(2026, 8, 15, 16, 22, 15, 102000)
        preceding_time = datetime(2026, 8, 15, 16, 21, 50, 858000)
        preceding_clear_time = datetime(2026, 8, 15, 16, 22, 23, 333000)
        terminal_evidence = (terminal_time, "092302101", "ⅤG")
        preceding_evidence = [(preceding_time, "092302101", "49-51DG")]
        normal_times = {
            ("092302101", "49-51DG"): [preceding_clear_time],
        }

        end_time = signal_route_extractor.shunting_route_end_time(
            terminal_evidence, preceding_evidence, normal_times
        )

        self.assertEqual(end_time, preceding_clear_time)

    def test_lock_cycle_matches_late_occupancy_without_time_window(self):
        path = [("station", "A"), ("station", "B")]
        changes = {
            path[0]: [(moment(1), 0), (moment(2), 2), (moment(40), 1), (moment(50), 0)],
            path[1]: [(moment(1), 0), (moment(3), 2), (moment(45), 1), (moment(55), 0)],
        }

        backed, occurrences, start, end = (
            signal_route_extractor.state_bound_candidate_occupancy(
                path, moment(5), changes
            )
        )

        self.assertTrue(backed)
        self.assertEqual([item[2] for item in occurrences], ["A", "B"])
        self.assertEqual(start, moment(2))
        self.assertEqual(end, moment(55))

    def test_initial_occupied_snapshot_is_not_lock_cycle_evidence(self):
        path = [("station", "13-14DG")]
        changes = {
            path[0]: [(moment(1), 1), (moment(20), 0)],
        }

        backed, occurrences, start, end = (
            signal_route_extractor.state_bound_candidate_occupancy(
                path, moment(5), changes
            )
        )

        self.assertTrue(backed)
        self.assertEqual(occurrences, [])
        self.assertIsNone(start)
        self.assertEqual(end, moment(20))

    def test_normal_path_at_open_requires_fallback(self):
        path = [("station", "A"), ("station", "B")]
        changes = {
            path[0]: [(moment(1), 0), (moment(2), 2)],
            path[1]: [(moment(1), 0)],
        }

        backed, occurrences, start, end = (
            signal_route_extractor.state_bound_candidate_occupancy(
                path, moment(5), changes
            )
        )

        self.assertFalse(backed)
        self.assertEqual(occurrences, [])
        self.assertIsNone(start)
        self.assertIsNone(end)

    def test_occupied_boundary_at_open_is_kept_as_evidence(self):
        path = [("station", "A")]
        changes = {
            path[0]: [(moment(1), 0), (moment(2), 2), (moment(4), 1), (moment(8), 0)],
        }

        backed, occurrences, start, end = (
            signal_route_extractor.state_bound_candidate_occupancy(
                path, moment(5), changes
            )
        )

        self.assertTrue(backed)
        self.assertEqual(occurrences, [(moment(4), "station", "A")])
        self.assertEqual(start, moment(2))
        self.assertEqual(end, moment(8))


if __name__ == "__main__":
    unittest.main()
