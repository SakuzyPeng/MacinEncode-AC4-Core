"""保护最低值是硬约束。排名偏差单独登记，不能在验收时放宽门限。"""

import unittest

from selection import compare, parse, stats


def result(first, second):
    pair = [first, second]
    return {**stats(pair), "measured": pair}


class Scores(unittest.TestCase):
    def test_lowest_object_cannot_be_exchanged_for_an_average_increase(self):
        rows = [result(1.0, 3.0), result(0.99999999999, 10.0), result(4.0, 1.0)]
        with self.assertRaisesRegex(AssertionError, "minimum"):
            compare(rows, 1, 0, range(3))
        chosen = compare(rows, 2, 0, range(3))
        self.assertEqual(chosen["eligible"], 2)
        self.assertEqual(chosen["changes_db"], [3.0, -2.0])

    def test_mean_below_reference_must_fail(self):
        rows = [result(1.0, 4.0), result(1.5, 2.0)]
        with self.assertRaisesRegex(AssertionError, "mean"):
            compare(rows, 1, 0, range(2))

    def test_suboptimal_result_is_explicit_when_constraints_hold(self):
        rows = [result(1.0, 2.0), result(1.0, 4.0), result(2.0, 4.0), {"rejected": "budget"}]
        comparison = compare(rows, 1, 0, range(4))
        self.assertEqual(comparison["rank"], 2)
        self.assertEqual(comparison["measured_best"], 2)
        self.assertEqual(comparison["mean_gap_db"], 0.5)
        self.assertEqual(comparison["mean_change_db"], 1.0)
        self.assertEqual(comparison["eligible"], 3)

    def test_no_comparison_with_rejected_manual_and_no_silent_input_vote(self):
        rows = [{"rejected": "budget"}, result(2.0, 3.0)]
        outcome = compare(rows, 1, None, range(2))
        self.assertNotIn("mean_change_db", outcome)
        self.assertEqual(stats([None, 3.0, 4.0]), {"minimum": 3.0, "mean": 3.5, "worst": 1})
        self.assertIsNone(stats([None])["mean"])

    def test_selection_log_must_agree_with_replay(self):
        log = "trial 0 ok minimum=1.0 mean=2.0 bytes=48 | --core-channels 9\n"
        log += "selected trial 0 of 1 (zero-based), scale factor 160 | --core-channels 9\n"
        self.assertEqual(parse(log)[1], 0)
        with self.assertRaises(AssertionError):
            parse(log.replace("channels 9", "channels 7", 1))


if __name__ == "__main__":
    unittest.main()
