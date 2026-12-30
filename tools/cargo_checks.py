"""Shared libtest contracts for the PocketHLE diagnostic runners."""

import re

ARM_MINIMUM = 5


def arm_command(cargo, target):
    return [
        cargo,
        "test",
        "--locked",
        "-p",
        "pocket-core",
        "--no-default-features",
        "--features",
        "arm-diagnostics",
        "--test",
        target,
        "--",
        "--nocapture",
        "--test-threads=1",
        "--color=never",
    ]


def checked_count(log, minimum, binaries=1, cases=()):
    """Require a complete libtest summary for each binary, even with exit code zero."""
    missing = set(cases)
    counts = []
    with log.open(encoding="utf-8", errors="replace") as stream:
        for line in stream:
            if match := re.match(r"^test result: ok\. (\d+) passed; 0 failed;", line):
                counts.append(int(match[1]))
            elif missing and (match := re.match(r"^test (\S+) \.\.\. ok$", line)):
                # Mesa uses full paths for --exact. Other suites specify leaf names.
                name = match[1]
                missing.discard(name if name in missing else name.rsplit("::", 1)[-1])
    if missing:
        raise ValueError(f"Missing successful tests: {', '.join(sorted(missing))}")
    if len(counts) != binaries or min(counts) < minimum:
        raise ValueError(
            f"Expected {binaries} test summaries with >= {minimum} passed each, got {counts}"
        )
    return sum(counts)
