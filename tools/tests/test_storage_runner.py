"""Exercise storage runner orchestration with simulated Cargo and fixture builds."""
import contextlib
import io
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

TOOLS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(TOOLS))
RUN = runpy.run_path(str(TOOLS / "run-storage-memory-tests.py"))


class StorageRunnerTests(unittest.TestCase):
    def invoke(self, options, outcomes):
        self.calls = []
        outcomes = iter(outcomes)

        def fake_run(command, stdout, **kwargs):
            self.calls.append(command)
            counts, status = next(outcomes)
            for count in counts:
                stdout.write(f"test result: ok. {count} passed; 0 failed; 0 ignored\n")
            return subprocess.CompletedProcess(command, status)

        with tempfile.TemporaryDirectory() as logs:
            argv = ["runner", "--cargo", "custom-cargo", "--logs", logs, *options]
            with patch.object(sys, "argv", argv), patch.object(subprocess, "run", fake_run), \
                    patch("shutil.which", return_value="tool"), contextlib.redirect_stdout(io.StringIO()):
                RUN["main"]()

    def test_requires_two_active_libraries(self):
        for counts in ([], [20], [20, 0], [0, 20], [1, 1, 1]):
            with self.subTest(counts=counts), self.assertRaisesRegex(SystemExit, "unit-001"):
                self.invoke([], [(counts, 0)])

    def test_repeat_only_runs_kernel_diagnostics(self):
        self.invoke(["--repeat", "3"], [([5, 6], 0), ([7], 0), ([10], 0)])
        self.assertEqual(len(self.calls), 3)
        for command in self.calls[1:]:
            self.assertIn("diagnostic_", command)
            self.assertIn("pocket-kernel", command)
            self.assertNotIn("pocket-winceapi", command)

    def test_incomplete_repeat_stops_before_guest(self):
        with self.assertRaisesRegex(SystemExit, "unit-002"):
            self.invoke(["--repeat", "2", "--guest"], [([5, 6], 0), ([6], 0)])

    def test_failed_build_stops_guest(self):
        with self.assertRaises(SystemExit) as failure:
            self.invoke(["--guest"], [([1, 2], 0), ([], 9)])
        self.assertEqual(failure.exception.code, 9)
        self.assertEqual(len(self.calls), 2)

    def test_guest_requires_all_five_cases(self):
        builds = [([1, 2], 0)] + [([], 0)] * 3
        for count in (0, 4):
            with self.assertRaisesRegex(SystemExit, "arm-unicorn"):
                self.invoke(["--guest"], builds + [([count], 0)])
        self.invoke(["--guest"], builds + [([5], 0)])
        self.assertEqual([Path(c[1]).parent.name for c in self.calls[1:4]], ["ram", "vfs", "timing"])
        command = self.calls[-1]
        self.assertEqual(command[0], "custom-cargo")
        self.assertEqual(command[command.index("--features") + 1], "arm-diagnostics")
        self.assertEqual(command[command.index("--test") + 1], "ram_guest")


if __name__ == "__main__":
    unittest.main()
