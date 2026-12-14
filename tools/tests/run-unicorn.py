#!/usr/bin/env python3
"""Run the C regressions against the native archive selected by the ARM tests."""
import json
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
FORK = ROOT / "vendor/unicorn-engine-sys"
CASES = ("unicorn-code-hooks", "unicorn-optimizations", "unicorn-tb-state")


def cargo_archive():
    command = [
        "cargo", "test", "--locked", "-p", "pocket-core", "--no-default-features",
        "--features", "arm-diagnostics", "--test", "ram_guest", "--test", "device_guest",
        "--no-run", "--message-format=json-render-diagnostics",
    ]
    result = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True)
    archives = set()
    for line in result.stdout.splitlines():
        msg = json.loads(line)
        if msg["reason"] != "build-script-executed":
            continue
        if msg["package_id"].split("#")[0] != "path+" + FORK.as_uri():
            continue
        if "static=unicorn" not in msg["linked_libs"]:
            continue
        for path in msg["linked_paths"]:
            if path.startswith("native="):
                archive = Path(path[len("native="):]) / "libunicorn.a"
                if archive.is_file():
                    archives.add(archive.resolve())
    if len(archives) != 1:
        raise RuntimeError(f"Expected one static PocketHLE Unicorn archive, got {archives}")
    return archives.pop()


def run_cases(archive):
    print(f"Linking against {archive}", flush=True)
    with tempfile.TemporaryDirectory() as tmp:
        for case in CASES:
            source = ROOT / "tools/tests" / (case + ".c")
            binary = Path(tmp) / case
            subprocess.run(["cc", "-O2", "-UNDEBUG", "-I", FORK / "include", source,
                            archive, "-pthread", "-lm", "-ldl", "-o", binary], check=True)
            subprocess.run([binary], check=True, timeout=120, cwd=tmp)
            print(f"PASS {case}", flush=True)


if __name__ == "__main__":
    run_cases(cargo_archive())
