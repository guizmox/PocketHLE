"""Regression tests for the CI launcher. No Rust toolchain or GPU required."""

import contextlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

RUN = runpy.run_path(str(Path(__file__).resolve().parents[1] / "run.py"))


class RunnerTests(unittest.TestCase):
    def invoke(self, options, outcomes):
        calls = []
        outcomes = iter(outcomes)

        def fake_run(command, stdout, **kwargs):
            calls.append(command)
            count, code = next(outcomes)
            if isinstance(count, list):
                for case in count:
                    stdout.write(f"test module::{case} ... ")
                    kwargs["stderr"].write("ALSA lib: cannot find card 0\n")
                    stdout.write("ok\n")
                count = len(count)
            if count is not None:
                stdout.write(f"test result: ok. {count} passed; 0 failed; 0 ignored\n")
            return subprocess.CompletedProcess(command, code)

        with tempfile.TemporaryDirectory() as output:
            argv = ["run.py", "--output", output, *options]
            with patch.object(sys, "argv", argv), patch.object(
                subprocess, "run", fake_run
            ), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                code = RUN["main"]()
            report = json.loads((Path(output) / "results.json").read_text())
            self.assertEqual(report["result"], "FAIL" if code else "PASS")
            return code, calls, report["suites"]

    def test_default_needs_no_guest_archive(self):
        code, calls, _ = self.invoke([], [(1, 0)] * 4)
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 4)

    def test_guest_build_failure_stops_before_cargo(self):
        code, calls, _ = self.invoke(["--guest"], [(None, 1)])
        self.assertEqual(code, 1)
        self.assertEqual(len(calls), 1)

    def test_arm_binaries_are_checked_independently(self):
        code, calls, suites = self.invoke(["--only", "arm"], [(10, 0), (0, 0)])
        self.assertEqual(code, 1)
        self.assertEqual([s["suite"] for s in suites], ["ram_guest", "device_guest"])
        for command in calls:
            self.assertEqual(command[command.index("--features") + 1], "arm-diagnostics")

    def test_guest_and_ci_use_same_tests(self):
        code, calls, _ = self.invoke(["--guest"], [(None, 0)] + [(5, 0)] * 6)
        self.assertEqual(code, 0)
        self.assertEqual(calls[-2:], self.invoke(["--only", "arm"], [(5, 0)] * 2)[1])

    def test_native_groups_enable_real_cpu_and_validate_each_binary(self):
        outcomes = [(minimum, 0) for minimum in RUN["NATIVE_BINARIES"].values()]
        outcomes.extend((cases, 0) for cases in RUN["NATIVE_CASES"].values())
        code, calls, suites = self.invoke(["--only", "native"], outcomes)
        self.assertEqual(code, 0)
        self.assertEqual(sum(row["passed"] for row in suites), 35)
        for command in calls:
            self.assertEqual(command[command.index("--features") + 1], "unicorn-tests")
            self.assertIn("--no-default-features", command)
        code, calls, _ = self.invoke(["--only", "native"], [(0, 0)])
        self.assertEqual((code, len(calls)), (1, 1))

    def test_selected_frontend_cases_must_actually_pass(self):
        desktop, android = RUN["FRONTEND_CASES"].values()
        code, calls, _ = self.invoke(["--only", "frontends"], [(desktop, 0), (android, 0)])
        self.assertEqual(code, 0)
        for command in calls:
            self.assertIn("arm-diagnostics", command)
            self.assertIn("--test-threads=1", command)
        self.assertIn("pockethle-gui", calls[0])
        self.assertIn("--lib", calls[1])
        wrong = desktop[:-1] + ["other_test"]
        code, _, suites = self.invoke(["--only", "frontends"], [(wrong, 0), (android, 0)])
        self.assertEqual(code, 1)
        self.assertIn(desktop[-1], suites[0]["error"])

    def test_desktop_failure_keeps_android_evidence_and_fails_group(self):
        android = RUN["FRONTEND_CASES"]["pocket-android-jni"]
        code, calls, suites = self.invoke(["--only", "frontends"], [(None, 101), (android, 0)])
        self.assertEqual(len(calls), 2)
        self.assertEqual([suite["exit_code"] for suite in suites], [101, 0])
        self.assertEqual(code, 1)

    def test_smoke_suites_are_independent_and_propagate_failures(self):
        code, calls, _ = self.invoke(["--only", "smoke"], [(None, 0)] * 5)
        self.assertEqual(code, 0)
        scripts = [Path(command[-1]) for command in calls]
        self.assertEqual(len(set(scripts)), 5)
        self.assertTrue(all(path.is_file() for path in scripts))
        code, calls, _ = self.invoke(["--only", "smoke"], [(None, 0), (None, 1)])
        self.assertEqual((code, len(calls)), (1, 2))

    def test_mesa_requires_all_cases_and_success(self):
        total = len(RUN["MESA_TESTS"])
        cases = RUN["MESA_TESTS"]
        self.assertEqual(len(set(cases)), total)
        wrong = cases[:-1] + ["gpu::tests::unrelated"]
        for output, status in [(None, 0), (cases[:-1], 0), (wrong, 0), (cases, 1), (cases, 0)]:
            with self.subTest(output=output, status=status):
                code, calls, _ = self.invoke(["--only", "mesa"], [(output, status)])
                self.assertEqual(code == 0, output == cases and status == 0)
                for case in cases:
                    self.assertIn(case, calls[0])
                self.assertIn("--exact", calls[0])
                self.assertIn("--ignored", calls[0])


if __name__ == "__main__":
    unittest.main()
