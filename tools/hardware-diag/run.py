#!/usr/bin/env python3
"""Run HARDWARE DIAG developer contract suites; keep hardware validation separate."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]


MESA_TESTS = [
    "gpu::tests::host_renderer_identity_matches_the_current_desktop_and_es_driver",
    "gpu::tests::simple_fragment_matches_complete_rgb565_for_textures_alpha_and_blending",
    "gpu::tests::untextured_shader_preserves_rgba_and_rgb565_color_precision",
]


def checked_count(log, minimum):
    # Every invocation targets one libtest binary. Ignore Cargo's own colored output.
    counts = re.findall(r"^test result: ok\. (\d+) passed;", log.read_text(encoding="utf-8", errors="replace"), re.M)
    if len(counts) != 1 or int(counts[0]) < minimum:
        raise ValueError(f"Expected one test summary with >= {minimum} passed, got {counts}")
    return int(counts[0])


def commands_for(args):
    cargo = ["cargo", "test", "--locked"]
    serial = ["--test-threads=1", "--color=never"]
    if args.only == "mesa":
        yield "mesa", cargo + ["--release", "-p", "pocket-gles", "--lib", "--",
                               "--ignored", "--exact", *serial, *MESA_TESTS], len(MESA_TESTS)
        return
    if args.guest:
        yield "build-hardware-diag", [sys.executable, str(ROOT / "tools/hardware-diag/build.py"),
                                      "--clang", args.clang, "--lld", args.lld], 0
    if not args.only:
        for package in ("pocket-kernel", "pocket-winceapi", "pocket-gles", "pocket-library"):
            yield package, cargo + ["-p", package, "--no-default-features", "--lib",
                                    "--", "--color=never"], 1
    if args.guest or args.only == "arm":
        for target in ("ram_guest", "device_guest"):
            yield target, cargo + ["-p", "pocket-core", "--no-default-features",
                                   "--features", "arm-diagnostics", "--test", target,
                                   "--", "--nocapture", *serial], 5
    if args.native_gpu:
        yield "native-gpu", cargo + ["-p", "pocket-gles", "--lib", "--", "--ignored",
                                     *serial, "--skip", "benchmark_inside_triangle_fast_path"], 1
        yield "native-presentation", cargo + ["-p", "pocket-winceapi", "--no-default-features",
                                              "--lib", "gles::tests::", "--", "--ignored", *serial], 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--guest", action="store_true", help="rebuild ARM fixtures and run Unicorn integration tests")
    parser.add_argument("--native-gpu", action="store_true", help="also execute normally ignored native GPU tests (needs a working host driver)")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lld", default="ld.lld")
    parser.add_argument("--timeout", type=int, default=900, help="seconds per build/test command")
    parser.add_argument("--output", type=Path, default=ROOT / "target/hardware-diag")
    parser.add_argument("--only", choices=["arm", "mesa"],
                        help="run just one CI group (arm requires build.py first)")
    args = parser.parse_args()
    if args.only and (args.guest or args.native_gpu):
        parser.error("--only cannot be combined with --guest or --native-gpu")
    if args.timeout <= 0:
        parser.error("--timeout must be positive")
    args.output.mkdir(parents=True, exist_ok=True)
    commands = list(commands_for(args))
    results = []
    for name, command, minimum in commands:
        log = args.output / (name + ".log")
        print("Running " + name, flush=True)
        error = None
        with log.open("w", encoding="utf-8") as output:
            try:
                code = subprocess.run(command, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT, timeout=args.timeout).returncode
            except (OSError, subprocess.TimeoutExpired) as exc:
                code = 1
                error = str(exc)
                output.write("\nRUNNER ERROR: " + error + "\n")
        passed = None
        if code == 0 and minimum:
            try:
                passed = checked_count(log, minimum)
            except (OSError, ValueError) as exc:
                code, error = 1, str(exc)
        if code or args.only:
            print(log.read_text(encoding="utf-8", errors="replace"), flush=True)
        if error:
            print(error, file=sys.stderr)
        results.append({"passed": passed, "suite": name, "exit_code": code, "log": str(log), "error": error})
        print(("PASS " if code == 0 else "FAIL ") + name, flush=True)
        # A failed build must not run an old diagnostic binary.
        if code != 0:
            break
    report = {"result": "PASS" if len(results) == len(commands) and all(r["exit_code"] == 0 for r in results) else "FAIL",
              "guest_arm_requested": args.guest or args.only == "arm",
              "native_gpu_requested": args.native_gpu or args.only == "mesa",
              "limits": "Default cargo ignored tests stay ignored. No physical camera/BT/GPS/audio or game run is certified. This is not an OS memory leak detector.",
              "suites": results}
    (args.output / "results.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print("Report: " + str(args.output / "results.json"))
    return 0 if report["result"] == "PASS" else 1


if __name__ == "__main__":
    raise SystemExit(main())
