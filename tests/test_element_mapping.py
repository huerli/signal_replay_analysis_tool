import sys
import tempfile
import unittest
from pathlib import Path


sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from map_digit_relation import build_element_mapping, build_relations, canonical_name
from tyd_digit_parser import DigitPoint


class ElementMappingTests(unittest.TestCase):
    def audit(self, kind, name, point_specs, condll=None):
        """Build real Digit relations and audit them against a small station INI."""
        device = dict(map_type=kind, map_code="element-1", map_name=name,
                      map_norm=canonical_name(name))
        points = [DigitPoint(index, point_name, address, 0, 0, 271)
                  for index, (point_name, address) in enumerate(point_specs, 1)]
        relations, summaries = build_relations([device], points)
        with tempfile.TemporaryDirectory() as directory:
            digit = Path(directory) / "stationDigit.ini"
            digit.write_text("[开关量]\n", encoding="utf-8")
            if condll is not None:
                (digit.parent / "stationCONDLL.ini").write_text(condll, encoding="utf-8")
            rows, issues, report = build_element_mapping([device], relations, summaries, digit)
        self.assertEqual(len(rows), 1)
        self.assertEqual(report["devices"], 1)
        self.assertEqual(report["relations"], len(relations))
        self.assertEqual(report["issues"], len(issues))
        return rows[0], issues, report

    @staticmethod
    def issue_text(issues):
        return "\n".join(str(issue.get(field, "")) for issue in issues
                         for field in ("category", "detail", "point", "device_name"))

    def test_matching_physical_names_and_ad_are_consistent(self):
        row, issues, report = self.audit(
            "signal", "D1", [("D1-H", 317), ("D1-B", 419)],
            "[信号机]\n1=0,D1,D1-H;0;317,D1-B;0;419\n")
        self.assertEqual(row["mapping_status"], "一致")
        self.assertEqual(row["primary_count"], 2)
        self.assertEqual(row["condll_ref_count"], 2)
        self.assertEqual(row["condll_logic_names"], "")
        self.assertEqual(issues, [])
        self.assertEqual(report["matched"], 1)

    def test_same_name_with_different_ad_reports_both_addresses(self):
        row, issues, report = self.audit(
            "signal", "D1", [("D1-H", 317)],
            "[信号机]\n1=0,D1,D1-H;0;419\n")
        self.assertNotEqual(row["mapping_status"], "一致")
        explanation = self.issue_text(issues)
        for expected in ("D1-H", "317", "419"):
            self.assertIn(expected, explanation)
        self.assertEqual(report["matched"], 0)
        self.assertGreater(report["issues"], 0)

    def test_missing_primary_mapping_is_reported(self):
        row, issues, report = self.audit(
            "signal", "D1", [],
            "[信号机]\n1=0,D1,D1-H;0;317\n")
        self.assertEqual(row["primary_count"], 0)
        self.assertNotEqual(row["mapping_status"], "一致")
        self.assertIn("D1-H", self.issue_text(issues))
        self.assertEqual(report["matched"], 0)
        self.assertGreater(report["issues"], 0)

    def test_auxiliary_relation_does_not_satisfy_missing_primary_mapping(self):
        row, issues, report = self.audit(
            "signal", "D1", [("D1-辅助", 317)],
            "[信号机]\n1=0,D1,D1-辅助;0;317\n")
        self.assertEqual(row["relation_count"], 1)
        self.assertEqual(row["primary_count"], 0)
        self.assertNotEqual(row["mapping_status"], "一致")
        self.assertTrue(issues)
        self.assertEqual(report["matched"], 0)

    def test_logic_index_is_not_compared_as_a_physical_ad(self):
        for logical_ref in ("1-QH;0;1;999", "1-QH;1;999"):
            with self.subTest(reference=logical_ref):
                row, issues, report = self.audit(
                    "switch", "1", [("1-L", 317), ("1-QH", 419)],
                    "[道岔]\n1=0,1,1-L;0;317," + logical_ref + "\n")
                self.assertEqual(row["condll_names"], "1-L")
                self.assertEqual(row["condll_logic_names"], "1-QH")
                self.assertEqual(row["condll_ref_count"], 2)
                self.assertIn("逻辑", row["mapping_status"] + row["mapping_note"])
                self.assertNotEqual(row["mapping_status"], "一致")
                self.assertNotIn("999", self.issue_text(issues))
                self.assertEqual(report["matched"], 0)
                self.assertEqual(report["logic_occupancy"], 1)

    def test_optional_condll_absence_preserves_mapping_as_unverified(self):
        row, issues, report = self.audit("signal", "D1", [("D1-H", 317)])
        self.assertEqual(row["primary_count"], 1)
        self.assertEqual(row["primary_digit_names"], "D1-H")
        self.assertEqual(row["primary_bit_positions"], "0")
        self.assertEqual(row["condll_ref_count"], 0)
        self.assertIn("未核验", row["mapping_status"] + row["mapping_note"])
        self.assertEqual(issues, [])
        self.assertEqual(report["condll"], "")
        self.assertEqual(report["matched"], 0)

    def test_logic_description_explains_missing_position_condition(self):
        row, issues, _ = self.audit(
            "switch", "10", [("10-L", 10), ("6-10-QH", 11), ("6-10-QB", 12)],
            "[道岔]\n1=0,10,10-L;0;10,L_6DH;1;0,L_6DB;1;1\n"
            "[逻辑开关量]\n1=L_6DH,1,2,6-10-QH;0;0;11,6-L;0;0;13\n"
            "2=L_6DB,1,2,6-10-QB;0;0;12,6-L;0;0;13\n")
        detail = row["mapping_note"]
        self.assertIn("10号道岔：回放未检查6号道岔定位", detail)
        self.assertIn("L_6DH = 6-10-QH 且 6-L", detail)
        self.assertIn("L_6DB = 6-10-QB 且 6-L", detail)
        self.assertIn("可能影响", detail)
        self.assertEqual(issues[0]["detail"], detail)

    def test_or_and_inverted_conditions_do_not_claim_position_is_required(self):
        for operator, inverted in ((2, 0), (1, 1)):
            row, _, _ = self.audit(
                "switch", "10", [("10-L", 10), ("6-10-QH", 11)],
                "[道岔]\n1=0,10,10-L;0;10,L_6DH;1;0\n"
                f"[逻辑开关量]\n1=L_6DH,{operator},2,6-10-QH;0;0;11,6-L;{inverted};0;13\n")
            self.assertNotIn("6号道岔定位", row["mapping_note"])
            self.assertIn(" 或 " if operator == 2 else "非 6-L", row["mapping_note"])

    def test_different_multisegment_track_does_not_match(self):
        row, issues, report = self.audit(
            "track", "3-7DG", [("3-7-QH", 317), ("3-7-QB", 419)],
            "[无岔区段]\n1=0,3-9-QH;0;317,3-9-QB;0;419\n")
        self.assertEqual(row["primary_count"], 2)
        self.assertEqual(row["condll_ref_count"], 0)
        self.assertEqual(row["condll_names"], "")
        self.assertNotEqual(row["mapping_status"], "一致")
        self.assertTrue(issues)
        self.assertIn("3-7DG", self.issue_text(issues))
        self.assertEqual(report["matched"], 0)

    def test_extra_primary_mapping_is_not_reported_as_complete_agreement(self):
        row, issues, report = self.audit(
            "signal", "D1", [("D1-H", 317), ("D1-B", 419)],
            "[信号机]\n1=0,D1,D1-H;0;317\n")
        self.assertEqual(row["primary_count"], 2)
        self.assertEqual(row["condll_ref_count"], 1)
        self.assertNotEqual(row["mapping_status"], "一致")
        self.assertIn("D1-B", row["mapping_note"] + self.issue_text(issues))
        self.assertEqual(report["matched"], 0)


if __name__ == "__main__":
    unittest.main()
