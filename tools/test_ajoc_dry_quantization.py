"""ADR-0008 单标记检查的正例和负对照，通过实际命令行入口运行。"""

import subprocess
import sys
import unittest
from pathlib import Path


class DryQuantizationTests(unittest.TestCase):
    def assert_marker(self, x, y, gain_db, indices, measured_db, expected_status):
        script = Path(__file__).with_name("check_ajoc_dry_quantization.py")
        result = subprocess.run(
            [
                sys.executable, str(script), "check", str(x), str(y),
                "--gain-db", str(gain_db), "--indices", *map(str, indices),
                f"--measured-db={measured_db}",
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, expected_status, result.stdout + result.stderr)

    def test_readback_and_measurement_are_checked_independently(self):
        # 15 对象受控码流的中置标记。用错误索引自算期望会放过最后一例。
        cases = [(60, 0.00850, 0), (55, 0.00850, 1), (60, -6.01231, 1), (55, -6.01231, 1)]
        for centre, db, status in cases:
            with self.subTest(centre=centre, db=db):
                self.assert_marker(31, 0, 0, [50, 50, centre, 50, 50], db, status)

    def test_original_gain_is_retained_in_the_core(self):
        # 原始 +6 dB，单听 0 dB。此时中置索引 55 正确。
        self.assert_marker(31, 0, 6, [50, 50, 55, 50, 50], -0.01212, 0)

    def test_regularization_changes_the_nearest_level(self):
        self.assert_marker(59, 25, 0, [50, 53, 50, 51, 59], -0.41637, 0)
        self.assert_marker(59, 25, 0, [50, 53, 50, 51, 60], 0.41075, 1)


if __name__ == "__main__":
    unittest.main()
