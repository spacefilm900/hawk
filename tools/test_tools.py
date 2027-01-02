#!/usr/bin/env python3
"""Unit tests for the Python harness itself (run by tools/regress.sh).

Run with `python3 tools/test_tools.py`.
"""

import os
import shutil
import subprocess
import sys
import tarfile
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


class SlowdownCompare(unittest.TestCase):
    """The slowdown alarm compares paired times, not two separate averages."""

    def setUp(self):
        import slowdown  # noqa: E402  (tools/ is already on sys.path)

        self.slowdown = slowdown

    def test_paired_ratio_ignores_a_shared_slow_round(self):
        # Both binaries were slow on round 2, as a noisy runner would do.
        # The paired median stays near 1, so this is not a slowdown.
        base = [1.00, 1.80, 1.02, 0.99, 1.01]
        head = [1.01, 1.82, 1.00, 1.00, 1.02]
        ratio = self.slowdown.paired_ratio(base, head)
        self.assertLess(ratio, 1.05)

    def test_paired_ratio_sees_a_real_slowdown(self):
        base = [1.00, 1.02, 0.99, 1.01, 1.00]
        head = [1.30, 1.33, 1.28, 1.31, 1.29]
        ratio = self.slowdown.paired_ratio(base, head)
        self.assertGreater(ratio, 1.25)

    def test_short_workloads_are_not_judged(self):
        # A 10 ms program can look 50% slower from timer noise alone.
        verdict = self.slowdown.judge_workload(
            "tiny",
            base_times=[0.010, 0.011, 0.010, 0.010, 0.011],
            head_times=[0.016, 0.015, 0.016, 0.015, 0.016],
            threshold=1.20,
            min_base=0.05,
            min_delta=0.03,
        )
        self.assertEqual(verdict.kind, "skip")

    def test_clear_slowdown_is_flagged(self):
        verdict = self.slowdown.judge_workload(
            "arith",
            base_times=[0.40, 0.41, 0.39, 0.40, 0.40],
            head_times=[0.56, 0.57, 0.55, 0.56, 0.56],
            threshold=1.20,
            min_base=0.05,
            min_delta=0.03,
        )
        self.assertEqual(verdict.kind, "slow")
        self.assertGreaterEqual(verdict.ratio, 1.20)

    def test_small_relative_change_is_ok(self):
        verdict = self.slowdown.judge_workload(
            "arith",
            base_times=[0.40, 0.41, 0.39, 0.40, 0.40],
            head_times=[0.42, 0.43, 0.41, 0.42, 0.42],
            threshold=1.20,
            min_base=0.05,
            min_delta=0.03,
        )
        self.assertEqual(verdict.kind, "ok")

    def test_workload_names_cover_speed_and_bench(self):
        names = {row[0] for row in self.slowdown.WORKLOADS}
        for needed in (
            "arithmetic",
            "function calls",
            "real calls",
            "field sum",
            "regex filter",
            "gsub",
            "regex FS + arrays",
            "printf",
        ):
            self.assertIn(needed, names)

    def test_unknown_only_name_is_rejected(self):
        # A mistyped --only must not report success without measuring.
        rc = self.slowdown.main(
            ["--base", "/no/such/hawkr", "--head", "/no/such/hawkr", "--only", "arithmatic"]
        )
        self.assertEqual(rc, 2)

    def test_ci_pins_the_pull_request_base_sha(self):
        root = Path(__file__).resolve().parent.parent
        for rel in (".github/workflows/ci.yml", "ci/github-ci.yml"):
            text = (root / rel).read_text(encoding="utf-8")
            self.assertIn(
                "github.event.pull_request.base.sha",
                text,
                f"{rel} should compare against the PR event base SHA",
            )

    def test_file_inputs_are_long_enough_for_github_runners(self):
        # The short GitHub file workloads were 0.07-0.13 s.  Scale them so
        # a 20% slowdown is at least 0.06 s, above the 0.03 s noise guard.
        self.assertGreaterEqual(self.slowdown.LARGE_LINES, 4_000_000)
        self.assertGreaterEqual(self.slowdown.PRINTF_LINES, 800_000)

    def test_effective_threshold_is_twenty_percent_on_a_third_second_run(self):
        needed = self.slowdown.effective_ratio_threshold(0.30)
        self.assertAlmostEqual(needed, 1.20)

    def test_twenty_percent_slowdown_on_a_third_second_run_is_flagged(self):
        verdict = self.slowdown.judge_workload(
            "field sum",
            base_times=[0.30, 0.30, 0.31, 0.30, 0.30],
            head_times=[0.36, 0.36, 0.37, 0.36, 0.36],
        )
        self.assertEqual(verdict.kind, "slow")
        self.assertGreaterEqual(verdict.ratio, 1.20)

    def test_slow_report_names_the_ratio_bar_and_the_delta_floor(self):
        # Paired ratio 1.20 and median delta 0.04 s: the decision is slow.
        # The report must not claim the ratio reached 1.30, which is what
        # 0.03 s / 0.10 s would require if the floor were a ratio cutoff.
        verdict = self.slowdown.judge_workload(
            "short",
            base_times=[0.05, 0.10, 0.10, 0.20, 0.20],
            head_times=[0.06, 0.12, 0.14, 0.24, 0.24],
            threshold=1.20,
            min_base=0.05,
            min_delta=0.03,
        )
        self.assertEqual(verdict.kind, "slow")
        self.assertAlmostEqual(verdict.ratio, 1.20)
        self.assertIn("1.200", verdict.detail)
        self.assertIn("0.030", verdict.detail)
        self.assertNotIn("1.300", verdict.detail)
        self.assertNotIn(">= 1.300", verdict.detail)


class AstCheckDeliberate(unittest.TestCase):
    """DELIBERATE covers a warning-text difference as well as accept/reject."""

    def setUp(self):
        import ast_check  # noqa: E402  (tools/ is already on sys.path)

        self.ast_check = ast_check

    def test_extra_args_is_listed_with_the_reason(self):
        listed = self.ast_check.DELIBERATE
        self.assertIn("golden/functions/extra_args.awk", listed)
        reason = listed["golden/functions/extra_args.awk"]
        self.assertTrue(reason)
        self.assertIn("warning", reason.lower())

    def test_same_tree_with_different_warning_text_is_deliberate(self):
        hawkr = (
            'Program([], [], [], [], '
            '["function g accepts only 1 value but is given 2 values; '
            'the extra one is not used"])'
        )
        pyawk = (
            'Program([], [], [], [], '
            '["line 2: function g called with 2 args, accepts only 1"])'
        )
        kind = self.ast_check.classify(
            "golden/functions/extra_args.awk", hawkr, pyawk
        )
        self.assertEqual(kind, "deliberate")

    def test_unlisted_warning_text_difference_is_a_mismatch(self):
        hawkr = 'Program([], [], [], [], ["hawkr warning"])'
        pyawk = 'Program([], [], [], [], ["pyawk warning"])'
        kind = self.ast_check.classify("golden/functions/other.awk", hawkr, pyawk)
        self.assertEqual(kind, "mismatch")

    def test_listed_program_with_a_different_tree_is_still_a_mismatch(self):
        hawkr = 'Program([Block([])], [], [], [], ["hawkr warning"])'
        pyawk = 'Program([], [], [], [], ["pyawk warning"])'
        kind = self.ast_check.classify(
            "golden/functions/extra_args.awk", hawkr, pyawk
        )
        self.assertEqual(kind, "mismatch")

    def test_listed_program_with_a_missing_or_extra_warning_is_a_mismatch(self):
        # The exemption is for different warning text, not for a warning
        # that one parser emits and the other does not.
        none = "Program([], [], [], [], [])"
        one = 'Program([], [], [], [], ["warning"])'
        two = 'Program([], [], [], [], ["warning", "another"])'
        name = "golden/functions/extra_args.awk"
        self.assertEqual(self.ast_check.classify(name, none, one), "mismatch")
        self.assertEqual(self.ast_check.classify(name, one, none), "mismatch")
        self.assertEqual(self.ast_check.classify(name, one, two), "mismatch")

    def test_warning_text_exemption_does_not_cover_accept_reject(self):
        # extra_args.awk is exempt only when both parsers accept the same
        # tree and the same positive number of warnings, with different text.
        kind = self.ast_check.classify(
            "golden/functions/extra_args.awk",
            "Program([], [], [], [], [])",
            "ERROR: rejected",
        )
        self.assertEqual(kind, "mismatch")

    def test_hawkr_accepts_pyawk_rejects_still_counts_when_listed(self):
        # Keep the original DELIBERATE meaning: hawkr accepts, pyawk rejects.
        self.ast_check.DELIBERATE["golden/example.awk"] = "hawkr accepts this"
        self.addCleanup(self.ast_check.DELIBERATE.pop, "golden/example.awk", None)
        kind = self.ast_check.classify(
            "golden/example.awk", "Program([], [], [], [], [])", "ERROR: rejected"
        )
        self.assertEqual(kind, "deliberate")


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


class TestingDocLimits(unittest.TestCase):
    """docs/TESTING.md must match the limits the tools actually apply."""

    def test_memory_limit_sentence_says_when_the_limit_applies(self):
        repo = Path(__file__).resolve().parent.parent
        differential = (repo / "tools" / "differential.py").read_text(encoding="utf-8")
        self.assertIn("ulimit -v", differential)
        self.assertIn("2>/dev/null", differential)
        docs = (repo / "docs" / "TESTING.md").read_text(encoding="utf-8")
        self.assertIn(
            "Each awk is limited to 1 GiB of memory where the system supports it, "
            "because mawk can use far more than that on one regex test and stall the check. "
            "macOS doesn't support this limit, so there the awks run without it.",
            docs,
        )

    def test_slowdown_sentence_includes_the_noise_guard(self):
        repo = Path(__file__).resolve().parent.parent
        import slowdown

        verdict = slowdown.judge_workload("x", [0.100] * 5, [0.125] * 5)
        self.assertEqual(verdict.kind, "ok")
        self.assertGreaterEqual(verdict.ratio, 1.20)
        self.assertLess(verdict.head_median - verdict.base_median, 0.03)
        docs = (repo / "docs" / "TESTING.md").read_text(encoding="utf-8")
        self.assertIn(
            "A workload counts as slower when the new build takes at least 20% longer "
            "and at least 0.03 seconds longer.",
            docs,
        )


class ReleaseArchive(unittest.TestCase):
    """The release packaging step must put examples/ in every archive."""

    def test_package_script_includes_examples_folder(self):
        repo = Path(__file__).resolve().parent.parent
        script = repo / "tools" / "package.sh"
        self.assertTrue(script.is_file(), "tools/package.sh is missing")

        work = Path(tempfile.mkdtemp(prefix="hawkr-package-"))
        self.addCleanup(shutil.rmtree, work)
        binary = work / "hawkr"
        binary.write_bytes(b"fake-hawkr")
        binary.chmod(0o755)

        name = "hawkr-test-archive"
        subprocess.run(
            ["bash", str(script), str(binary), name, str(work / "dist")],
            check=True,
            cwd=repo,
        )
        archive = work / "dist" / f"{name}.tar.gz"
        self.assertTrue(archive.is_file(), f"missing archive {archive}")

        with tarfile.open(archive, "r:gz") as tar:
            names = set(tar.getnames())

        expected = {
            f"{name}/hawkr",
            f"{name}/hawkr.1",
            f"{name}/README.md",
            f"{name}/LICENSE",
            f"{name}/MINRX-LICENSE",
            f"{name}/CHANGELOG.md",
            f"{name}/examples/README.md",
            f"{name}/examples/count.awk",
            f"{name}/examples/data/garden.txt",
            f"{name}/examples/expected/count.out",
        }
        missing = sorted(expected - names)
        self.assertEqual(missing, [], f"archive is missing {missing}")

        # Every file under examples/ in the repository must be in the archive.
        for path in sorted((repo / "examples").rglob("*")):
            if path.is_file():
                rel = path.relative_to(repo).as_posix()
                self.assertIn(f"{name}/{rel}", names, f"archive is missing {rel}")

    def test_package_script_replaces_examples_on_rerun(self):
        repo = Path(__file__).resolve().parent.parent
        script = repo / "tools" / "package.sh"
        work = Path(tempfile.mkdtemp(prefix="hawkr-package-rerun-"))
        self.addCleanup(shutil.rmtree, work)
        binary = work / "hawkr"
        binary.write_bytes(b"fake-hawkr")
        binary.chmod(0o755)

        name = "hawkr-test-archive"
        dist = work / "dist"
        cmd = ["bash", str(script), str(binary), name, str(dist)]
        subprocess.run(cmd, check=True, cwd=repo)

        stale = dist / name / "examples" / "stale.txt"
        stale.write_text("leftover from an earlier package\n", encoding="utf-8")
        subprocess.run(cmd, check=True, cwd=repo)

        archive = dist / f"{name}.tar.gz"
        with tarfile.open(archive, "r:gz") as tar:
            names = set(tar.getnames())

        self.assertNotIn(f"{name}/examples/examples", names)
        self.assertNotIn(f"{name}/examples/examples/README.md", names)
        self.assertNotIn(f"{name}/examples/stale.txt", names)
        self.assertIn(f"{name}/examples/README.md", names)
        self.assertIn(f"{name}/examples/count.awk", names)

    def test_packaged_changelog_history_links_are_not_relative(self):
        repo = Path(__file__).resolve().parent.parent
        script = repo / "tools" / "package.sh"
        work = Path(tempfile.mkdtemp(prefix="hawkr-package-links-"))
        self.addCleanup(shutil.rmtree, work)
        binary = work / "hawkr"
        binary.write_bytes(b"fake-hawkr")
        binary.chmod(0o755)

        name = "hawkr-test-archive"
        subprocess.run(
            ["bash", str(script), str(binary), name, str(work / "dist")],
            check=True,
            cwd=repo,
        )
        archive = work / "dist" / f"{name}.tar.gz"
        with tarfile.open(archive, "r:gz") as tar:
            changelog = tar.extractfile(f"{name}/CHANGELOG.md").read().decode("utf-8")
            names = set(tar.getnames())

        self.assertNotIn(f"{name}/docs/HISTORY.md", names)
        self.assertNotIn("](docs/HISTORY.md)", changelog)
        self.assertEqual(
            changelog.count(
                "](https://github.com/spacefilm900/hawkr/blob/main/docs/HISTORY.md)"
            ),
            3,
        )
        self.assertNotIn(f"{name}/PLAN.md", names)
        self.assertNotIn("](PLAN.md)", changelog)
        self.assertIn(
            "](https://github.com/spacefilm900/hawkr/blob/main/PLAN.md)",
            changelog,
        )

    def test_package_script_rejects_an_empty_name(self):
        repo = Path(__file__).resolve().parent.parent
        script = repo / "tools" / "package.sh"
        work = Path(tempfile.mkdtemp(prefix="hawkr-package-empty-"))
        self.addCleanup(shutil.rmtree, work)
        binary = work / "hawkr"
        binary.write_bytes(b"fake-hawkr")
        binary.chmod(0o755)

        dist = work / "dist"
        dist.mkdir()
        marker = dist / "keep-me.tar.gz"
        marker.write_bytes(b"existing-archive")

        result = subprocess.run(
            ["bash", str(script), str(binary), "", str(dist)],
            cwd=repo,
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertTrue(marker.is_file(), "empty NAME deleted the distribution directory")
        self.assertEqual(marker.read_bytes(), b"existing-archive")


if __name__ == "__main__":
    unittest.main()
