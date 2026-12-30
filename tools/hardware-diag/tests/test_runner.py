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
    INTEL_GPU = "gles::multisample_tests::intel_multisample_egl_roundtrip_gpu"

    def invoke(self, options, outcomes):
        calls = []
        outcomes = iter(outcomes)

        def fake_run(command, stdout, **kwargs):
            calls.append(command)
            count, code = next(outcomes)
            if isinstance(count, list):
                for case in count:
                    full_name = case if "::" in case else f"module::{case}"
                    stdout.write(f"test {full_name} ... ")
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

    def test_mesa_checks_both_packages_independently(self):
        gles = RUN["MESA_TESTS"]
        intel = [self.INTEL_GPU]
        self.assertEqual(len(set(gles)), 7)
        code, calls, suites = self.invoke(["--only", "mesa"], [(gles, 0), (intel, 0)])
        self.assertEqual(code, 0)
        self.assertEqual([row["suite"] for row in suites], ["mesa", "mesa-winceapi"])
        self.assertEqual([row["passed"] for row in suites], [7, 1])
        self.assertNotEqual(suites[0]["log"], suites[1]["log"])
        self.assertEqual(len(calls), 2)
        for command, package, cases in zip(calls, ["pocket-gles", "pocket-winceapi"], [gles, intel]):
            self.assertEqual(command[command.index("-p") + 1], package)
            for flag in ("--locked", "--release", "--lib", "--exact", "--ignored", "--test-threads=1"):
                self.assertIn(flag, command)
            self.assertEqual(command[-len(cases):], cases)

    def test_mesa_rejects_missing_or_unsuccessful_cases_in_either_package(self):
        gles = RUN["MESA_TESTS"]
        intel = [self.INTEL_GPU]
        for index, cases in enumerate((gles, intel)):
            prefix = [(gles, 0)] if index else []
            wrong = cases[:-1] + ["wrong_module::" + cases[-1].split("::")[-1]]
            for output, status in [(None, 0), (cases[:-1], 0), (wrong, 0), (cases, 1), (len(cases), 0)]:
                with self.subTest(index=index, output=output, status=status):
                    code, calls, suites = self.invoke(["--only", "mesa"], prefix + [(output, status)])
                    self.assertEqual(code, 1)
                    self.assertEqual(len(calls), index + 1)
                    self.assertNotEqual(suites[-1]["exit_code"], 0)


if __name__ == "__main__":
    unittest.main()
