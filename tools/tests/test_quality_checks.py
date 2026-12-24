"""Offline regression tests for workspace policy and CI diagnostics."""

import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
TOOLS = ROOT / "tools"
workspace = runpy.run_path(str(TOOLS / "check-workspace.py"))
artifact = {"reason": "compiler-artifact", "manifest_path": "crates/example/Cargo.toml"}
done = {"reason": "build-finished", "success": True}


def warning(*rows, path="src/lib.rs"):
    return {
        **artifact,
        "reason": "compiler-message",
        "message": {
            "level": "warning",
            "code": {"code": "clippy::example"},
            "message": "example",
            "spans": [
                {"is_primary": True, "file_name": path, "line_start": row, "column_start": 4}
                for row in rows
            ],
        },
    }


def write_log(path, events):
    path.write_text("".join(json.dumps(e) + "\n" for e in events), encoding="utf-8")


class TemporaryCase(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)


class WorkspaceTests(TemporaryCase):
    def test_inheritance_and_lock(self):
        root = self.root
        (root / "Cargo.toml").write_text(
            '[workspace.package]\nversion="1.0.0"\nrust-version="1.90"'
        )
        lock = root / "Cargo.lock"
        lock.write_text('[[package]]\nname="app"\nversion="1.0.0"')
        manifest = root / "frontends/app/Cargo.toml"
        manifest.parent.mkdir(parents=True)
        manifest.write_text("[package]\nversion.workspace=true\nrust-version.workspace=true")
        package = dict(
            name="app",
            id="app",
            version="1.0.0",
            rust_version="1.90",
            manifest_path=str(manifest),
            dependencies=[],
        )
        data = dict(packages=[package], workspace_members=["app"])
        check = workspace["check"]
        self.assertEqual(check(root, data)[1], [])
        manifest.write_text('[package]\nversion="1.0.0"\nrust-version.workspace=true')
        self.assertIn("inherit version", check(root, data)[1][0])
        lock.write_text('[[package]]\nname="app"\nversion="0.9.9"')
        self.assertIn("Cargo.lock", check(root, data)[1][-1])
        with self.assertRaises(ValueError):
            check(root, dict(data, workspace_members=["app", "missing"]))

    def test_runtime_edges(self):
        def package(name, *deps):
            return dict(
                name=name, manifest_path=str(self.root / name / "Cargo.toml"), dependencies=deps
            )

        def dep(name, kind=None):
            return dict(
                path=str(self.root / name),
                kind=kind,
                optional=True,
                rename="alias",
                target="cfg(unix)",
            )

        packages = [
            package("core", dep("a"), dep("b", "dev"), dep("c", "build")),
            package("a"),
            package("b"),
            package("c"),
        ]
        self.assertEqual(workspace["dependencies"](packages)["core"], {"a"})

    def test_indirect_boundaries(self):
        graph = {"pocket-snapshot": {"helper"}, "helper": {"pocket-kernel"}, "pocket-kernel": set()}
        check = workspace["check_boundaries"]
        self.assertIn("helper -> pocket-kernel", check(graph, set())[0])
        graph["helper"] = {"desktop"}
        graph["desktop"] = set()
        self.assertEqual(len(check(graph, {"desktop"})), 2)

    def test_frontends_share_libraries_without_importing_one_another(self):
        check = workspace["check_boundaries"]
        graph = {"desktop": {"session"}, "android": {"session"}, "session": set()}
        apps = {"desktop", "android"}
        self.assertEqual(check(graph, apps), [])
        graph["desktop"].add("android")
        self.assertEqual(check(graph, apps), ["Forbidden dependency: desktop -> android"])
        graph["desktop"].remove("android")
        graph["session"].add("android")
        self.assertIn("Forbidden dependency: desktop -> session -> android", check(graph, apps))

    def test_each_gui_enables_snapshots_independently(self):
        check = workspace["check_session_contract"]
        for gui in ("pocket-desktop", "pocket-android-jni"):
            with self.subTest(gui=gui):
                features = {"unicorn": ["engine"], "engine": ["unicorn", "pocket-session/snapshots"]}
                packages = [{"name": gui, "features": features}]
                graph = {gui: {"pocket-session"}}
                self.assertEqual(check(graph, packages), [])
                features["engine"].remove("pocket-session/snapshots")
                self.assertEqual(check(graph, packages), [f"{gui}/unicorn must enable pocket-session/snapshots"])
                graph[gui].clear()
                self.assertEqual(check(graph, packages), [f"{gui} must depend directly on pocket-session"])

    def test_snapshot_feature_requires_the_native_engine(self):
        check = workspace["check_session_contract"]
        features = {"snapshots": ["unicorn"], "unicorn": ["pocket-core/unicorn"]}
        packages = [{"name": "pocket-session", "features": features}]
        graph = {"pocket-session": {"pocket-core"}}
        self.assertEqual(check(graph, packages), [])
        for name in features:
            with self.subTest(name=name):
                saved = features[name]
                features[name] = []
                self.assertEqual(len(check(graph, packages)), 1)
                features[name] = saved

    def test_record_contract(self):
        source = """pub struct KernelSnapshot {
    0x0101, 2 => heap: Heap, decode = heap::read;
    0x0102, 1 => size: u32, decode = read = 0;
}"""
        guide = """| `0x0101` | 2 | Required | Memory | `heap` |
| `0x0102` | 1 | Optional | Memory | `size` |"""
        check = workspace["check_records"]
        self.assertEqual(check(source, guide), [])
        for bad in (
            guide.replace("2 |", "3 |"),
            guide.replace("Optional", "Required"),
            guide.splitlines()[0],
        ):
            self.assertTrue(check(source, bad))
        with self.assertRaises(ValueError):
            check(source, guide + "\n" + guide)


class DiagnosticTests(TemporaryCase):
    def compare(self, base, current, *flags):
        write_log(self.root / "before", base)
        write_log(self.root / "after", current)
        return subprocess.run(
            [
                sys.executable,
                TOOLS / "check-clippy-regressions.py",
                *flags,
                self.root / "old",
                self.root / "before",
                self.root / "new",
                self.root / "after",
            ],
            capture_output=True,
            text=True,
        ).returncode

    def test_moved_lines_and_repeated_targets(self):
        old = warning(1, path=str(self.root / "old/crates/example/src/lib.rs"))
        vendor = dict(warning(2), manifest_path="vendor/example/Cargo.toml")
        self.assertEqual(self.compare([old, done], [warning(5), warning(5), vendor, done]), 0)

    def test_occurrences(self):
        base = [warning(1), done]
        current = [warning(2, 3), done]
        self.assertEqual(self.compare(base, current), 1)
        self.assertEqual(self.compare(base, current, "--advisory"), 0)

    def test_invalid_streams_always_fail(self):
        for events in (
            [],
            [done],
            [artifact],
            [artifact, done, done],
            [artifact, dict(done, success=False)],
            [artifact, dict(done, success="false")],
            [None, done],
            [dict(artifact, manifest_path=""), done],
        ):
            with self.subTest(events=events):
                self.assertEqual(self.compare([artifact, done], events, "--advisory"), 2)


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "requires Bash")
class WorkflowTests(TemporaryCase):
    def setUp(self):
        super().setUp()
        # Run in a disposable directory, without a checkout, native dependencies or network.
        (self.root / "tools").mkdir()
        shutil.copy(TOOLS / "check-clippy-regressions.py", self.root / "tools")
        self.stub(
            "git",
            r"""
case "$1" in
  cat-file) [[ -z "$MISSING" ]];;
  fetch) exit 1;;
  worktree)
    if [[ "$2" == add ]]; then
      mkdir -p "$4/crates/pocket-winceapi"
      echo POCKETHLE_FFMPEG_STATIC_DIR > "$4/crates/pocket-winceapi/build.rs"
    else
      [[ "$4" == "$RUNNER_TEMP"/clippy.*/base ]] || exit 8
      rm -r "$4"
    fi;;
  diff) exit 0;;
  *) exit 9;;
esac""",
        )
        self.stub(
            "cargo",
            r'''
if [[ "$PWD" == */base ]]; then
  cat "$RUNNER_TEMP/before"
  exit "$BASE_STATUS"
fi
cat "$RUNNER_TEMP/after"
exit "$CURRENT_STATUS"''',
        )
        write_log(self.root / "before", [artifact, done])
        write_log(self.root / "after", [warning(1), done])

    def stub(self, name, body):
        path = self.root / name
        path.write_text("#!/usr/bin/env bash\nset -e\n" + body)
        path.chmod(0o755)

    def invoke(self, event, status, **options):
        env = dict(
            os.environ,
            PATH=str(self.root) + os.pathsep + os.environ["PATH"],
            GITHUB_WORKSPACE=str(self.root),
            GITHUB_SHA="b" * 40,
            BASE_SHA="a" * 40,
            RUNNER_TEMP=str(self.root),
            GITHUB_EVENT_NAME=event,
            BASE_STATUS="0",
            CURRENT_STATUS="0",
            MISSING="",
        )
        env.update(options)
        result = subprocess.run(
            ["bash", TOOLS / "check-clippy.sh"],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, status, result.stderr)
        self.assertFalse(list(self.root.glob("clippy.*")))
        return result.stdout

    def test_baseline_policy(self):
        self.invoke("pull_request", 1)
        self.invoke("push", 0)
        self.invoke("pull_request", 1, MISSING="yes")
        self.assertIn("::warning::", self.invoke("push", 0, BASE_STATUS="3"))
        self.invoke("push", 7, MISSING="yes", CURRENT_STATUS="7")
        self.invoke("push", 7, CURRENT_STATUS="7")

    def test_without_baseline(self):
        self.invoke("workflow_dispatch", 7, CURRENT_STATUS="7")
        self.invoke("push", 0, BASE_SHA="0" * 40)


class CompatibilityTests(unittest.TestCase):
    def test_constant_inventory(self):
        coredll = ROOT / "crates/pocket-winceapi/src/coredll"
        bindings = []
        for source in ("exports.rs", "wave_out.rs"):
            text = (coredll / source).read_text(encoding="utf-8")
            entries = re.findall(
                r'\.register_constant\(\s*dll,\s*"([^"]+)",\s*([^,\s]+),', text
            )
            self.assertEqual(len(entries), text.count(".register_constant("), source)
            bindings.extend(entries)
        guide = (ROOT / "docs/WINCE-RUNTIME.md").read_text(encoding="utf-8")
        table = guide.split("| COREDLL API | Response |", 1)[1].split("\n\n", 1)[0]
        rows = re.findall(r"^\| `([^`]+)` \| `([^`]+)` \|", table, re.M)
        self.assertTrue(rows)
        self.assertCountEqual(bindings, rows, "Review the runtime guide after changing an API")


if __name__ == "__main__":
    unittest.main()
