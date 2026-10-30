import unittest

from signal_route_extractor import DigitReplayAudit


def refs(kind):
    return [dict(digit_name=f"XX-{suffix}" if kind == "signal" else f"9-{suffix}",
                 relation_suffix=suffix, digit_bit_position=i, qualifier="")
            for i, suffix in enumerate(("H", "L") if kind == "signal" else ("QH", "QB"))]


class DigitReplayAuditTests(unittest.TestCase):
    def test_missing_bits_are_not_reported_as_all_zero_and_zero_run_ends(self):
        audit = DigitReplayAudit("station")
        for second, bits, value in [(0, {}, -1), (1, {0: 0, 1: 0}, -1),
                                    (2, {0: 0, 1: 0}, -1), (3, {0: 1, 1: 0}, 1)]:
            audit.observe(f"2026-10-28 14:11:0{second}.000", "signal", "s1", "XX",
                          refs("signal"), bits, value)
        issues = audit.finish()
        self.assertEqual(len(issues), 1)
        self.assertEqual(issues[0]["time"], "2026-10-28 14:11:01.000")
        self.assertEqual(issues[0]["end_time"], "2026-10-28 14:11:03.000")
        self.assertIn("共2帧", issues[0]["detail"])
        self.assertIn("XX-H[位0]=0", issues[0]["detail"])
        self.assertEqual(issues[0]["object_code"], "s1")

    def test_long_red_is_reported_and_short_red_is_not(self):
        for end, expected in (("14:11:02.000", 0), ("14:12:00.000", 1)):
            audit = DigitReplayAudit("station", track_timeout=30)
            for time_text in ("14:11:00.000", end):
                audit.observe("2026-10-28 " + time_text, "track", "t1", "9DG",
                              refs("track"), {0: 1, 1: 0}, 1)
            issues = audit.finish()
            self.assertEqual(len(issues), expected)
            if issues:
                self.assertEqual(issues[0]["category"], "区段持续红光带")
                self.assertIn("9-QH[位0]=1", issues[0]["detail"])
                self.assertIn("截至日志末尾仍持续", issues[0]["detail"])

    def test_conflict_and_all_zero_are_separate_intervals(self):
        audit = DigitReplayAudit("station")
        audit.observe("2026-10-28 14:11:00.000", "signal", "s1", "XX", refs("signal"), {0: 1, 1: 1}, -1)
        audit.observe("2026-10-28 14:11:01.000", "signal", "s1", "XX", refs("signal"), {0: 0, 1: 0}, -1)
        self.assertEqual([r["category"] for r in audit.finish()],
                         ["信号灯色码位冲突", "信号灯色码位全部为0"])
