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
            if count is not None:
                stdout.write(f"test result: ok. {count} passed; 0 failed; 0 ignored\n")
            return subprocess.CompletedProcess(command, code)

        with tempfile.TemporaryDirectory() as output:
            argv = ["run.py", "--output", output, *options]
            with patch.object(sys, "argv", argv), patch.object(subprocess, "run", fake_run), \
                    contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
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

    def test_mesa_requires_all_cases_and_success(self):
        total = len(RUN["MESA_TESTS"])
        for count, status in [(None, 0), (total - 1, 0), (total, 1), (total, 0)]:
            with self.subTest(count=count, status=status):
                code, calls, _ = self.invoke(["--only", "mesa"], [(count, status)])
                self.assertEqual(code == 0, count == total and status == 0)
                self.assertIn("--exact", calls[0])
                self.assertIn("--ignored", calls[0])


if __name__ == "__main__":
    unittest.main()
