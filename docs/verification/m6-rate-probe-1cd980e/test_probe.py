"""从本目录运行 python3 -m unittest test_probe。"""

import unittest

from probe import raw_frame_sizes


class SyncFrameSizesTest(unittest.TestCase):
    def test_short_and_extended_lengths(self):
        short = bytes.fromhex("ac41 0001 12 0000")
        extended = bytes.fromhex("ac41 ffff 00ffff") + bytes(65535 + 2)
        self.assertEqual(raw_frame_sizes(short + extended), [1, 65535])

    def test_truncated_header_payload_or_crc(self):
        frame = bytes.fromhex("ac41 0003 010203 0000")
        extended_header = bytes.fromhex("ac41 ffff 010000")
        invalid = [b"", bytes.fromhex("ac41 0000 0000"), frame[:1], frame[:2], frame[:3],
                   extended_header[:4], extended_header[:5], extended_header[:6], extended_header,
                   frame + frame[:-3], frame + frame[:-2], frame + frame[:-1]]
        for data in invalid:
            with self.subTest(data=data), self.assertRaises(ValueError):
                raw_frame_sizes(data)
