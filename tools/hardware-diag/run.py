#!/usr/bin/env python3
"""Run HARDWARE DIAG developer contract suites; keep hardware validation separate."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from cargo_checks import ARM_MINIMUM, arm_command, checked_count


MESA_TESTS = [
    "gpu::shared_root_tests::persistent_root_recreates_consumer_and_keeps_deferred_readback_valid",
    "gpu::shared_root_tests::packed_rgb565_shader_matches_all_colors_backlights_and_odd_rows",
    "gpu::shared_root_tests::shared_reconstruction_program_links_on_desktop_and_es",
    "gpu::shared_root_tests::android_conversion_program_links_with_the_actual_vertex_shader",
    "gpu::tests::host_renderer_identity_matches_the_current_desktop_and_es_driver",
    "gpu::tests::simple_fragment_matches_complete_rgb565_for_textures_alpha_and_blending",
    "gpu::tests::untextured_shader_preserves_rgba_and_rgb565_color_precision",
]


# Keep the original Mesa log name for existing CI consumers.
MESA_SUITES = {
    "mesa": ("pocket-gles", MESA_TESTS),
    "mesa-winceapi": (
        "pocket-winceapi",
        ["gles::multisample_tests::intel_multisample_egl_roundtrip_gpu"],
    ),
}


# These integration binaries otherwise compile to zero tests in the default workspace.
NATIVE_BINARIES = {"conversions": 2, "scalar_f32": 6, "scalar_f64": 5, "small_copy": 4}

# Filter on function names so reorganizing Rust modules does not change coverage.
NATIVE_CASES = {
    "pocket-kernel": [
        "char_next_w_guest_read_failure_returns_to_the_checked_handler",
        "multiply_executes_with_exact_wrapping_result_and_preserves_the_abi",
        "char_next_w_preserves_nul_and_advances_one_utf16_unit",
        "arm_long_multiply_returns_the_wrapping_product",
        "inflate_native_rect_handles_null_shrink_and_wrapping_without_adjacent_writes",
        "native_point_in_rect_matches_signed_half_open_boundaries_on_read_only_memory",
        "rectangle_helpers_are_coredll_only_and_reject_unreachable_pools",
    ],
    "pocket-winceapi": [
        "ce_font_callback_executes_arm_and_thumb_and_restores_original_continuation",
        "ce_notify_callback_executes_arm_and_thumb_and_ignores_callback_result",
        "power_off_stops_guest_instructions_until_new_input_and_remains_snapshotable",
        "sip_callback_cold_restores_through_common_frames_and_releases_scratch",
        "cold_arm_restore_resumes_numeric_and_tree_callbacks_without_duplicating_changes",
        "clipboard_lock_cache_and_caller_owned_copy_survive_a_cold_arm_restore",
        "allocated_messages_survive_serialized_kernel_and_arm_memory_restore",
        "deferred_callbacks_and_window_properties_survive_serialized_cold_arm_restore",
        "a_native_ole_call_resumes_after_cold_archive_restore_and_releases_exactly_once",
        "get_version_ex_checks_the_entire_output_before_writing",
        "ioctl_output_fills_writable_pages_and_preserves_surrounding_bytes",
    ],
}
FRONTEND_CASES = {
    "pocket-desktop": [
        "desktop_runner_executes_parallel_children_and_surviving_orphan",
        "desktop_child_process_publishes_exit_before_joining_its_orphan",
        "desktop_runner_executes_vfs_diagnostic_and_cleans_probe_files",
    ],
    "pocket-android-jni": [
        "android_runner_ramtest_processes_and_orphan_complete",
        "android_runner_vfstest_sharing_rename_quota_and_repeat_cleanup",
        "disabled_process_launch_reproduces_android_vfs_report",
    ],
}
SMOKE_SUITES = ("guest", "cpu_benchmark", "gles_benchmark", "memory_benchmark", "score_summary")


def commands_for(args):
    cargo = ["cargo", "test", "--locked"]
    serial = ["--test-threads=1", "--color=never"]
    if args.only == "smoke":
        for suite in SMOKE_SUITES:
            script = ROOT / "tools/hardware-diag/tests" / (suite + "_smoke.py")
            yield suite, [sys.executable, "-B", str(script)], 0
        return
    if args.only == "native":
        flags = ["--no-default-features", "--features", "unicorn-tests"]
        for target, minimum in NATIVE_BINARIES.items():
            yield target, cargo + [
                "-p",
                "pocket-kernel",
                *flags,
                "--test",
                target,
                "--",
                *serial,
            ], minimum
        for package, cases in NATIVE_CASES.items():
            yield package, cargo + [
                "-p",
                package,
                *flags,
                "--lib",
                "--",
                *serial,
                "--format=pretty",
                *cases,
            ], len(cases)
        return
    if args.only == "frontends":
        for package, cases in FRONTEND_CASES.items():
            target = ["--bin", "pockethle-gui"] if package == "pocket-desktop" else ["--lib"]
            yield package, cargo + [
                "--release",
                "-p",
                package,
                *target,
                "--features",
                "arm-diagnostics",
                "--",
                *serial,
                "--format=pretty",
                *cases,
            ], len(cases)
        return
    if args.only == "mesa":
        for name, (package, cases) in MESA_SUITES.items():
            yield name, cargo + [
                "--release",
                "-p",
                package,
                "--lib",
                "--",
                "--ignored",
                "--exact",
                *serial,
                *cases,
            ], len(cases)
        return
    if args.guest:
        yield "build-hardware-diag", [
            sys.executable,
            str(ROOT / "tools/hardware-diag/build.py"),
            "--clang",
            args.clang,
            "--lld",
            args.lld,
        ], 0
    if not args.only:
        for package in ("pocket-kernel", "pocket-winceapi", "pocket-gles", "pocket-library"):
            yield package, cargo + [
                "-p",
                package,
                "--no-default-features",
                "--lib",
                "--",
                "--color=never",
            ], 1
    if args.guest or args.only == "arm":
        for target in ("ram_guest", "device_guest"):
            yield target, arm_command("cargo", target), ARM_MINIMUM
    if args.native_gpu:
        yield "native-gpu", cargo + [
            "-p",
            "pocket-gles",
            "--lib",
            "--",
            "--ignored",
            *serial,
            "--skip",
            "benchmark_inside_triangle_fast_path",
        ], 1
        yield "native-presentation", cargo + [
            "-p",
            "pocket-winceapi",
            "--no-default-features",
            "--lib",
            "gles::tests::",
            "--",
            "--ignored",
            *serial,
        ], 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--guest",
        action="store_true",
        help="rebuild ARM fixtures and run Unicorn integration tests",
    )
    parser.add_argument(
        "--native-gpu",
        action="store_true",
        help="also execute normally ignored native GPU tests (needs a working host driver)",
    )
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lld", default="ld.lld")
    parser.add_argument("--timeout", type=int, default=900, help="seconds per build/test command")
    parser.add_argument("--output", type=Path, default=ROOT / "target/hardware-diag")
    parser.add_argument(
        "--only",
        choices=["arm", "mesa", "native", "frontends", "smoke"],
        help="run just one CI group (arm, frontends and smoke require build.py first)",
    )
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
        # Host libraries such as ALSA write to stderr in the middle of libtest
        # status lines. Keep stdout intact for the per-test success check.
        stderr_log = args.output / (name + ".stderr.log")
        with log.open("w", encoding="utf-8") as output, stderr_log.open(
            "w", encoding="utf-8"
        ) as diagnostics:
            try:
                code = subprocess.run(
                    command, cwd=ROOT, stdout=output, stderr=diagnostics, timeout=args.timeout
                ).returncode
            except (OSError, subprocess.TimeoutExpired) as exc:
                code = 1
                error = str(exc)
                output.write("\nRUNNER ERROR: " + error + "\n")
        passed = None
        if code == 0 and minimum:
            try:
                required = ()
                if args.only == "native":
                    required = NATIVE_CASES.get(name, ())
                elif args.only == "frontends":
                    required = FRONTEND_CASES[name]
                elif args.only == "mesa":
                    required = MESA_SUITES[name][1]
                passed = checked_count(log, minimum, cases=required)
            except (OSError, ValueError) as exc:
                code, error = 1, str(exc)
        if stderr_log.stat().st_size:
            with log.open("ab") as output, stderr_log.open("rb") as diagnostics:
                output.write(b"\n--- stderr ---\n")
                shutil.copyfileobj(diagnostics, output)
        stderr_log.unlink()
        if code or args.only:
            print(log.read_text(encoding="utf-8", errors="replace"), flush=True)
        if error:
            print(error, file=sys.stderr)
        results.append(
            {"passed": passed, "suite": name, "exit_code": code, "log": str(log), "error": error}
        )
        print(("PASS " if code == 0 else "FAIL ") + name, flush=True)
        # A failed build must not run an old diagnostic binary.
        # Each frontend invokes cargo test independently with its own target.
        if code != 0 and args.only != "frontends":
            break
    report = {
        "group": args.only,
        "result": (
            "PASS"
            if len(results) == len(commands) and all(r["exit_code"] == 0 for r in results)
            else "FAIL"
        ),
        "guest_arm_requested": args.guest or args.only in ("arm", "frontends", "smoke"),
        "native_gpu_requested": args.native_gpu or args.only == "mesa",
        "limits": "Default cargo ignored tests stay ignored. No physical camera/BT/GPS/audio or game run is certified. This is not an OS memory leak detector.",
        "suites": results,
    }
    (args.output / "results.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print("Report: " + str(args.output / "results.json"))
    return 0 if report["result"] == "PASS" else 1


if __name__ == "__main__":
    raise SystemExit(main())
