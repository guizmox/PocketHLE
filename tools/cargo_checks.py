"""Shared libtest contracts for the PocketHLE diagnostic runners."""
import re

ARM_MINIMUM = 5


def arm_command(cargo, target):
    return [cargo, "test", "--locked", "-p", "pocket-core", "--no-default-features",
            "--features", "arm-diagnostics", "--test", target, "--", "--nocapture",
            "--test-threads=1", "--color=never"]


def checked_count(log, minimum, binaries=1):
    """Require a complete libtest summary for each binary, even with exit code zero."""
    with log.open(encoding="utf-8", errors="replace") as stream:
        counts = [int(match[1]) for line in stream
                  if (match := re.match(r"^test result: ok\. (\d+) passed; 0 failed;", line))]
    if len(counts) != binaries or min(counts) < minimum:
        raise ValueError(f"Expected {binaries} test summaries with >= {minimum} passed each, got {counts}")
    return sum(counts)
