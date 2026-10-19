"""Regression coverage through analyze() and its emitted route event CSV."""

import csv
import importlib.util
import sys
import tempfile
import unittest
from datetime import datetime, timedelta
from pathlib import Path
from unittest.mock import patch


MODULE_PATH = Path(__file__).resolve().parents[1] / "signal_route_extractor.py"
SPEC = importlib.util.spec_from_file_location("signal_analysis_regression_extractor", MODULE_PATH)
extractor = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
sys.modules[SPEC.name] = extractor
SPEC.loader.exec_module(extractor)

STATION = "123456701"


def timestamp(seconds):
    return (datetime(2026, 1, 1) + timedelta(seconds=seconds)).strftime(
        "%Y-%m-%d %H:%M:%S.000"
    )


class SnapshotMatch:
    def __init__(self, signal, tracks):
        self.values = {
            "station": STATION,
            "lights": "{D1=" + str(signal) + "}",
            "switches": "{}",
            "rails": "{" + ", ".join(
                f"{name}={value}" for name, value in zip(("A", "B"), tracks)
            ) + "}",
            "switch_occupies": None,
        }

    def group(self, key):
        return self.values[key]


class TwoTrackShuntingTopology:
    def __init__(self, *_args):
        self.station_name = "test"
        self.signals_by_name = {"D1": {"code": "signal"}}
        self.switch_code_by_name = {}
        self.switch_name_by_code = {}
        self.signal_function_type_by_name = {"D1": 5}
        self.signal_attach_by_name = {}
        self.track_codes_by_name = {name: [STATION + name] for name in ("A", "B")}
        self.edges = [extractor.Edge(STATION + name, "x", "y", name) for name in ("A", "B")]

    def candidates(self, *_args):
        return [extractor.Candidate(
            start_node="x", end_node="y", end_signals=["END"],
            end_signal_codes=["end"], end_flags=[""], passed_signals=[],
            passed_signal_codes=[], track_names=["A", "B"],
            track_codes=[STATION + "A", STATION + "B"], requirements=[],
            switch_requirements={}, ambiguous=False,
        )]

    def approach_tracks(self, *_args):
        return [], []


class StubConnection:
    def close(self):
        pass


def analyze_frames(frames, filename="route_events.csv"):
    with tempfile.TemporaryDirectory() as directory:
        directory = Path(directory)
        log = directory / "snapshots.log"
        log.touch()
        output = directory / "output"
        args = extractor.build_parser().parse_args([
            "--map", "unused.map", "--log", str(log),
            "--station-code", STATION, "--output-dir", str(output),
            "--code-map-json", "unused.json",
        ])
        records = [
            (datetime(2026, 1, 1) + timedelta(seconds=seconds), 0, index,
             "", "tdcs", SnapshotMatch(signal, tracks))
            for index, (seconds, signal, tracks) in enumerate(frames)
        ]
        with (
            patch.object(extractor, "load_code_maps_from_json", return_value={
                STATION: {3: ["D1"], 2: [], 12: ["A", "B"]},
            }),
            patch.object(extractor, "open_map", return_value=StubConnection()),
            patch.object(extractor, "StationTopology", TwoTrackShuntingTopology),
            patch.object(extractor, "iter_log_records", return_value=iter(records)),
        ):
            extractor.analyze(args)
        with (output / filename).open(encoding="utf-8-sig", newline="") as stream:
            return list(csv.DictReader(stream))


class SignalAnalysisRegressionTest(unittest.TestCase):
    def test_same_snapshot_evidence_is_exported_in_path_order_without_loss(self):
        candidate = extractor.Candidate(
            "x", "y", ["END"], ["end"], [""], [], [],
            ["B", "A"], [STATION + "B", STATION + "A"], [], {}, False,
        )
        with patch.object(TwoTrackShuntingTopology, "candidates", return_value=[candidate]):
            events = analyze_frames([
                (0, 4, [0, 0]), (1, 4, [2, 2]), (2, 3, [2, 2]),
                (3, 3, [1, 1]), (4, 4, [1, 1]), (6, 4, [1, 0]),
            ])
        self.assertEqual(len(events), 1)
        self.assertEqual(events[0]["matched_occupancy_count"], "2")
        self.assertEqual(events[0]["occupied_sequence"], "B→A")
        self.assertEqual(events[0]["evidence_times"], timestamp(3) + "," + timestamp(3))

    def test_raw_signal_changes_are_visible_when_normalized_state_is_unchanged(self):
        events = analyze_frames([
            (0, 1, [0, 0]), (1, 5, [0, 0]), (2, 6, [0, 0]),
            (3, 1, [0, 0]), (4, 4, [0, 0]),
        ], "signal_events.csv")
        self.assertEqual([row["raw_new_value"] for row in events], ["1", "5", "6", "1", "4"])
        self.assertEqual([row["new_value"] for row in events], ["4", "0", "0", "4", "4"])
        self.assertEqual(events[1]["raw_old_value"], "1")
        self.assertEqual(events[1]["old_value"], "4")
        self.assertEqual(events[2]["raw_old_value"], "5")

    def test_signal_close_is_release_start_even_when_track_clears_later(self):
        events = analyze_frames([
            (0, 4, [0, 0]), (1, 4, [2, 2]), (2, 3, [2, 2]),
            (3, 3, [1, 2]), (4, 4, [1, 2]), (5, 4, [1, 1]),
            (6, 4, [0, 1]), (10, 4, [0, 0]),
        ])
        self.assertEqual(len(events), 1)
        self.assertEqual(events[0]["close_time"], timestamp(4))
        self.assertEqual(events[0]["route_release_start_time"], timestamp(4))

    def assert_preoccupied_route_ends_at_preceding_track_clear(self, destination_clears):
        # A is already occupied when D1 opens. B is the destination: its
        # eventual clearance must not extend the movement beyond A's clearance.
        frames = [
            (0, 4, [1, 0]), (1, 4, [1, 2]), (2, 3, [1, 2]),
            (4, 4, [1, 2]), (5, 4, [1, 1]), (6, 4, [0, 1]),
            (10, 4, [0, 0 if destination_clears else 1]),
        ]
        events = analyze_frames(frames)
        self.assertEqual(len(events), 1)
        event = events[0]
        self.assertEqual(event["open_time"], timestamp(2))
        self.assertEqual(event["close_time"], timestamp(4))
        with self.subTest(field="route_release_start_time"):
            self.assertEqual(event["route_release_start_time"], timestamp(4))
        with self.subTest(field="route_end_time"):
            self.assertEqual(event["route_end_time"], timestamp(6))

    def test_preoccupied_preceding_track_ends_route_while_destination_stays_occupied(self):
        self.assert_preoccupied_route_ends_at_preceding_track_clear(False)

    def test_preoccupied_preceding_track_ends_route_before_destination_clears(self):
        self.assert_preoccupied_route_ends_at_preceding_track_clear(True)


if __name__ == "__main__":
    unittest.main()
