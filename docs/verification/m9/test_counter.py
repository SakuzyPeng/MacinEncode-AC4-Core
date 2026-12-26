"""用最小 TOC 片段替换 10 位序号，检验多次回绕和保留码。"""

import unittest

from audit import Spec
from readback import FILL, split


class Counter(unittest.TestCase):
    def test_counter_wraps_to_one(self):
        spec = Spec(5, 1, 1)
        for k, value in [(0, 0), (1, 1), (1020, 1020), (1021, 1), (2040, 1020), (2041, 1)]:
            for written in (value, 1021, k % 1024):
                head = f"10{written:010b}0111011"
                header = head + "0" * 6 + "001" + "0" * 35 + "0001001" + "0" * 15
                packet = FILL.make_toc(header, [1, 1]) + b"xy"
                if written == value:
                    split(packet, k, spec, True)
                else:
                    with self.assertRaises(AssertionError):
                        split(packet, k, spec, True)


if __name__ == "__main__":
    unittest.main()
