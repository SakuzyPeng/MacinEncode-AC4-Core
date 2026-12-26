"""仅需要 NumPy。"""

import unittest

import numpy as np
from reference import gains, grid_position, probe_matrix


class Space(unittest.TestCase):
    def test_single_columns_and_height(self):
        for n in [5, 7, 9, 11]:
            for i in range(n):
                np.testing.assert_array_equal(gains(n, grid_position(n, i)), np.eye(n)[i])
            for x in range(-31, 32, 4):
                for y in range(-31, 32, 4):
                    for z in [-1, 0, 1 / 15, 1 / 3, 1]:
                        p = gains(n, (x / 31, y / 31, z))
                        self.assertAlmostEqual(np.dot(p, p), 1.0, places=13)
                        if n == 5:
                            np.testing.assert_array_equal(p, gains(n, (x / 31, y / 31, 0)))

    def test_side_back_and_height_order(self):
        self.assertEqual(np.argmax(gains(11, (-1, 0, 0))), 3)
        self.assertEqual(np.argmax(gains(11, (-1, -1, 0))), 9)
        self.assertEqual(np.argmax(gains(9, (-1, -1, 0))), 3)
        self.assertEqual(np.argmax(gains(9, (-1, -1, 1))), 7)
        self.assertEqual(np.argmax(gains(7, (-1, -1, 1))), 5)
        self.assertAlmostEqual(gains(7, (0, 1, 0.5))[2], np.sqrt(0.5))
        self.assertAlmostEqual(gains(7, (0, 1, 0.5))[5], 0.5)

    def test_swap_or_loss(self):
        for n in [5, 7, 9, 11]:
            frequencies = 375 * np.arange(1, n + 1)
            marker = np.sin(2 * np.pi * frequencies[:, None] * np.arange(8192) / 48000)
            self.assertEqual(probe_matrix(marker, frequencies)[1], [])
            marker[[0, -1]] = marker[[-1, 0]]
            marker[1] = 0
            self.assertEqual(probe_matrix(marker, frequencies)[1], [0, 1, n - 1])
            with self.assertRaises(ValueError):
                probe_matrix(marker[:, :-1], frequencies)


if __name__ == "__main__":
    unittest.main()
