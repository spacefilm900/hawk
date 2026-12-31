#!/usr/bin/env python3
"""Unit tests for the Python harness itself (run by tools/regress.sh).

Run with `python3 tools/test_tools.py`.
"""

import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import corpus  # noqa: E402  (needs the sys.path line above)


class ExtraEnv(unittest.TestCase):
    """`Case.extra_env` reads `<name>.environ`: one NAME=value per line."""

    def case_with(self, text: str) -> corpus.Case:
        directory = Path(tempfile.mkdtemp(prefix="hawkr-test-tools-"))
        self.addCleanup(shutil.rmtree, directory)
        (directory / "x.environ").write_text(text, encoding="utf-8")
        return corpus.Case("golden", "x", directory)

    def test_valid_lines(self):
        case = self.case_with("A=1\n\nB=\nC= x=y \n")
        self.assertEqual(case.extra_env(), {"A": "1", "B": "", "C": " x=y "})

    def test_line_without_equals_is_an_error(self):
        # Silently reading `LC_ALL` as LC_ALL="" would change the locale.
        with self.assertRaisesRegex(ValueError, "LC_ALL"):
            self.case_with("A=1\nLC_ALL\n").extra_env()

    def test_empty_name_is_an_error(self):
        with self.assertRaisesRegex(ValueError, "=v"):
            self.case_with("=v\n").extra_env()


class HawkrEnvAlias(unittest.TestCase):
    """HAWKR_* wins when set; the old HAWK_* name is still read."""

    def setUp(self):
        self._saved = {
            key: os.environ.get(key)
            for key in ("HAWKR_VOLUME_TESTS", "HAWK_VOLUME_TESTS")
        }
        for key in self._saved:
            os.environ.pop(key, None)

    def tearDown(self):
        for key, value in self._saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value

    def test_new_name_wins_when_both_are_set(self):
        os.environ["HAWKR_VOLUME_TESTS"] = "/new"
        os.environ["HAWK_VOLUME_TESTS"] = "/old"
        self.assertEqual(corpus.env_hawkr("HAWKR_VOLUME_TESTS", "HAWK_VOLUME_TESTS"), "/new")

    def test_old_name_is_used_when_new_name_is_unset(self):
        os.environ["HAWK_VOLUME_TESTS"] = "/old"
        self.assertEqual(corpus.env_hawkr("HAWKR_VOLUME_TESTS", "HAWK_VOLUME_TESTS"), "/old")


class VmFuzzCoverage(unittest.TestCase):
    """The engine cross-check must exercise the areas the audit listed."""

    def test_required_features_are_named(self):
        import vm_fuzz

        for name in (
            "cli-v",
            "cli-F",
            "argv-rewrite",
            "argv-assign",
            "rs-regex",
            "rs-paragraph",
            "long-record",
            "deep-recursion",
            "rand",
        ):
            self.assertIn(name, vm_fuzz.REQUIRED_FEATURES)

    def test_close_order_same_path_is_a_documented_non_goal(self):
        import vm_fuzz

        self.assertIn("close order", vm_fuzz.__doc__.lower())
        self.assertIn("non-goal", vm_fuzz.__doc__.lower())

    def test_feature_marks_match_the_final_operands(self):
        # A later RS or long-record branch can drop file operands.  The
        # coverage marks must follow the command line that actually runs.
        import random
        import vm_fuzz

        rng = random.Random(1)
        saw_assign = False
        saw_rewrite = False
        for _ in range(400):
            gen = vm_fuzz.Gen(rng, False)
            _prog, argv, _files, _stdin = gen.invocation(False)
            if "argv-assign" in gen.features:
                saw_assign = True
                self.assertIn("FS=:", argv)
            if "argv-rewrite" in gen.features:
                saw_rewrite = True
                self.assertTrue("filea" in argv or "fileb" in argv)
        self.assertTrue(saw_assign, "seed 1 never produced argv-assign")
        self.assertTrue(saw_rewrite, "seed 1 never produced argv-rewrite")


if __name__ == "__main__":
    unittest.main()
