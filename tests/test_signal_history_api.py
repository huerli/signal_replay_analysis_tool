import importlib.util
import hashlib
import json
import sys
import unittest
from argparse import Namespace
from datetime import datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit


MODULE_PATH = (
    Path(__file__).resolve().parents[1]
    / "signal_replay&analysis_tool"
    / "signal_route_extractor.py"
)
SPEC = importlib.util.spec_from_file_location("signal_route_extractor_history", MODULE_PATH)
signal_route_extractor = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
sys.modules[SPEC.name] = signal_route_extractor
SPEC.loader.exec_module(signal_route_extractor)


class JsonResponse:
    def __init__(self, payload):
        self.payload = payload

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc_value, traceback):
        return False

    def read(self):
        return json.dumps(self.payload).encode("utf-8")


class SignalHistoryApiTest(unittest.TestCase):
    def test_analyze_reaches_online_fetch_without_validating_local_logs(self):
        class StopAfterFetch(Exception):
            pass

        with TemporaryDirectory() as output_dir:
            args = Namespace(
                log="/missing/stale.log",
                logs=["/missing/stale.log"],
                signal_api_url="http://lsp.teeechina.com:19113",
                signal_api_start_ts=100,
                signal_api_end_ts=200,
                signal_api_timeout=30.0,
                signal_api_user="",
                signal_api_password="",
                station_code=["0922931"],
                map="/unused.map",
                output_dir=output_dir,
            )
            with patch.object(
                signal_route_extractor,
                "fetch_history_signal_data",
                side_effect=StopAfterFetch,
            ) as fetch:
                with self.assertRaises(StopAfterFetch):
                    signal_route_extractor.analyze(args)

        fetch.assert_called_once_with(
            "http://lsp.teeechina.com:19113", "0922931", 100, 200,
            30.0, "", "",
        )

    def test_local_mode_still_requires_a_log(self):
        args = Namespace(log="", logs=[], signal_api_url="")

        with self.assertRaisesRegex(ValueError, "至少需要选择一份信号日志"):
            signal_route_extractor.normalize_log_paths(args)

    def test_time_window_is_symmetric_in_minutes(self):
        center = datetime(2026, 8, 19, 12, 0, 0)

        start_ts, end_ts = signal_route_extractor.history_signal_time_window(center, 30)

        self.assertEqual(end_ts - start_ts, 60 * 60)
        self.assertEqual((start_ts + end_ts) // 2, int(center.timestamp()))

    def test_time_chunks_are_at_most_two_hours(self):
        chunks = signal_route_extractor.history_signal_time_chunks(100, 14_600)

        self.assertEqual(chunks, [(100, 7_300), (7_300, 14_500), (14_500, 14_600)])

    def test_get_signature_includes_query_parameters(self):
        url = (
            "http://lsp.teeechina.com:19113/jdf/signal/getHistorySignalData"
            "?t=1787143190&staCode=0922931&startTs=1787072734&endTs=1787076334"
        )
        source = (
            "/signal/getHistorySignalData"
            "?t=1787143190&staCode=0922931&startTs=1787072734&endTs=1787076334"
        )
        self.assertEqual(
            signal_route_extractor.history_signal_get_signature(url),
            hashlib.md5(source.encode("utf-8")).hexdigest(),
        )

    def test_code_200_takes_precedence_over_inconsistent_success_false(self):
        payload = {
            "code": 200,
            "msg": "success",
            "success": False,
            "data": [{
                "time": 1787074552,
                "dataList": [{
                    "time": 1787074552,
                    "staCode": "093522500",
                    "lightValMap": {"S": 2},
                    "switchValMap": {"22": 2},
                    "railwayValMap": {"II G": 2},
                }],
            }],
        }

        with patch.object(
            signal_route_extractor.urllib.request,
            "urlopen",
            return_value=JsonResponse(payload),
        ):
            records, response = signal_route_extractor.fetch_history_signal_data(
                "http://lsp.teeechina.com:19113", "0935225", 1787074458, 1787074578
            )

        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["staCode"], "093522500")
        self.assertEqual(records[0]["lightValueMap"], {"S": 2})
        self.assertEqual(records[0]["switchValueMap"], {"22": 2})
        self.assertEqual(records[0]["railValueMap"], {"II G": 2})
        self.assertEqual(response, payload)

    def test_error_code_is_not_accepted_even_when_success_is_true(self):
        self.assertFalse(signal_route_extractor._history_response_succeeded({
            "code": 1, "success": True,
        }))

    def test_code_maps_are_built_from_history_keys_without_truncating_station_code(self):
        records = [{
            "staCode": "093522500",
            "lightValueMap": {"S": 2},
            "switchValueMap": {"22": 2},
            "railValueMap": {"ⅡG": 0},
        }, {
            "staCode": "093522500",
            "lightValueMap": {"D1": 4},
            "switchValueMap": {"23": 3},
            "railValueMap": {"4DG": 1},
        }]

        code_maps = signal_route_extractor.code_maps_from_history_records(records)

        self.assertEqual(list(code_maps), ["093522500"])
        self.assertEqual(code_maps["093522500"], {
            2: ["22", "23"], 3: ["S", "D1"], 12: ["ⅡG", "4DG"],
        })

    def test_fetch_batches_and_deduplicates_boundary_records(self):
        requested_ranges = []

        def open_request(request, timeout):
            query = parse_qs(urlsplit(request.full_url).query)
            chunk_start = int(query["startTs"][0])
            chunk_end = int(query["endTs"][0])
            requested_ranges.append((chunk_start, chunk_end))
            return JsonResponse({
                "success": True,
                "data": [
                    {"time": chunk_start, "lightValueMap": {"X": 4}},
                    {"time": chunk_end, "lightValueMap": {"X": 4}},
                ],
            })

        with patch.object(signal_route_extractor.urllib.request, "urlopen", open_request):
            records, response = signal_route_extractor.fetch_history_signal_data(
                "http://lsp.teeechina.com:19113", "0922931", 100, 10_900
            )

        self.assertEqual(requested_ranges, [(100, 7_300), (7_300, 10_900)])
        self.assertEqual([record["time"] for record in records], [100, 7_300, 10_900])
        self.assertTrue(response["batched"])
        self.assertEqual(response["chunkCount"], 2)

    def test_login_uses_post_payload_and_signature(self):
        captured = {}

        def open_request(request, timeout):
            if urlsplit(request.full_url).path == "/auth/login":
                captured["url"] = request.full_url
                captured["headers"] = dict(request.headers)
                captured["body"] = json.loads(request.data.decode("utf-8"))
                return JsonResponse({"code": 0, "data": {"tenantId": "tenant-a"}, "token": "token-a"})
            captured["history_signature"] = request.headers["Signature"]
            captured["history_url"] = request.full_url
            return JsonResponse({
                "code": 0,
                "data": [{"time": 100, "lightValueMap": {"X": 4}}],
            })

        with patch.object(signal_route_extractor.urllib.request, "urlopen", open_request):
            records, _ = signal_route_extractor.fetch_history_signal_data(
                "http://lsp.teeechina.com:19113", "0922931", 100, 200,
                username="yqb", password="Yqb0423!",
            )

        self.assertEqual(len(records), 1)
        self.assertEqual(captured["body"], {"t": captured["body"]["t"]})
        expected_signature = hashlib.md5(
            str(captured["body"]["t"]).encode("utf-8")
        ).hexdigest()
        self.assertEqual(captured["headers"]["Signature"], expected_signature)
        self.assertEqual(captured["headers"]["Appcode"], "teee")
        self.assertEqual(
            captured["history_signature"],
            signal_route_extractor.history_signal_get_signature(captured["history_url"]),
        )


if __name__ == "__main__":
    unittest.main()
