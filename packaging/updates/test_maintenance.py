import unittest
from maintenance import patch_only

BASE = """
version = 4
[[package]]
name = "itoa"
version = "1.0.18"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc"
"""
PATCH = BASE.replace("1.0.18", "1.0.19").replace("abc", "def")


class Policy(unittest.TestCase):
    def test_only_known_patch(self):
        self.assertTrue(patch_only(BASE, PATCH))
        for other in (BASE, PATCH.replace("1.0.19", "1.0.17"),
                      PATCH.replace("1.0.19", "1.1.1"), PATCH.replace("def", "abc"),
                      PATCH.replace("itoa", "log"), PATCH + 'dependencies = ["other"]'):
            self.assertFalse(patch_only(BASE, other))
        self.assertFalse(patch_only(BASE.replace("itoa", "ring"), PATCH.replace("itoa", "ring")))
