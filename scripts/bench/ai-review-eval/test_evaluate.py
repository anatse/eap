import importlib.util
import json
import unittest
from pathlib import Path


MODULE = Path(__file__).with_name("evaluate.py")
SPEC = importlib.util.spec_from_file_location("ai_review_eval", MODULE)
evaluate_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(evaluate_module)


class EvaluationTests(unittest.TestCase):
    def test_scores_findings_feedback_cost_and_latency_per_profile(self):
        dataset = json.loads((MODULE.parent / "sets/v1.json").read_text())
        first, second = dataset["cases"]
        result = evaluate_module.evaluate(dataset, {"profiles": [{
            "profile": "reviewer@3",
            "runs": [
                {"case_id": first["id"], "outcome": "findings", "findings": first["expected_findings"], "cost_micros": 12, "latency_ms": 20},
                {"case_id": second["id"], "outcome": "findings", "findings": [second["expected_findings"][0]], "human_dismissed_fingerprints": [evaluate_module.fingerprint(second["expected_findings"][1])], "cost_micros": 15, "latency_ms": 25},
            ],
        }]})["profiles"][0]

        self.assertTrue(result["complete"])
        self.assertEqual((result["true_positives"], result["false_positives"], result["false_negatives"]), (2, 1, 0))
        self.assertEqual(result["precision"], 2 / 3)
        self.assertEqual(result["recall"], 1.0)
        self.assertEqual((result["total_cost_micros"], result["total_latency_ms"]), (27, 45))
        self.assertEqual(result["human_dismissals"], 1)

    def test_incomplete_result_and_unknown_cost_are_not_reported_as_success_or_zero(self):
        dataset = json.loads((MODULE.parent / "sets/v1.json").read_text())
        first = dataset["cases"][0]
        result = evaluate_module.evaluate(dataset, {"profiles": [{
            "profile": "reviewer@3",
            "runs": [{"case_id": first["id"], "outcome": "unavailable", "cost_micros": None, "latency_ms": 7}],
        }]})["profiles"][0]

        self.assertFalse(result["complete"])
        self.assertEqual(result["false_negatives"], 3)
        self.assertIsNone(result["total_cost_micros"])
        self.assertEqual(result["total_latency_ms"], 7)
        self.assertEqual(result["missing_cases"], ["missing-boundary-test"])

    def test_platform_eval_records_are_scored_from_saved_case_results_and_receipts(self):
        dataset = json.loads((MODULE.parent / "sets/v1.json").read_text())
        cases = []
        for case in dataset["cases"]:
            cases.append({
                "case_id": case["id"],
                "profile_id": "profile-id",
                "profile_version": 3,
                "status": "completed",
                "result": {"outcome": "findings", "findings": case["expected_findings"]},
                "usage_receipts": [{
                    "is_unknown": False,
                    "provider_usage": {"cost": {"amount_micros": 10}},
                }],
                "latency_ms": 25,
            })

        result = evaluate_module.evaluate(dataset, {"cases": cases})["profiles"][0]
        self.assertEqual(result["profile"], "profile-id@3")
        self.assertTrue(result["complete"])
        self.assertEqual((result["precision"], result["recall"]), (1.0, 1.0))
        self.assertEqual((result["total_cost_micros"], result["total_latency_ms"]), (20, 50))


if __name__ == "__main__":
    unittest.main()
