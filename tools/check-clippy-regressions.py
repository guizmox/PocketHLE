#!/usr/bin/env python3
"""Compare completed Cargo Clippy JSON streams for first-party workspace code."""

import argparse
import json
from collections import defaultdict
from pathlib import Path


def diagnostics(root, log):
    warnings = defaultdict(set)
    success = False
    with log.open(encoding="utf-8") as stream:
        for line in stream:
            event = json.loads(line)
            reason = event["reason"]
            if reason == "build-finished":
                success = event["success"]
            if reason != "compiler-message":
                continue
            message = event["message"]
            lint = (message["code"] or {}).get("code", "")
            if message["level"] != "warning" or not lint.startswith("clippy::"):
                continue
            manifest = Path(event["manifest_path"])
            if not manifest.is_relative_to(root):
                continue
            member = manifest.relative_to(root).parent
            if member.parts[:1] not in {("crates",), ("frontends",)}:
                continue

            span = next((span for span in message["spans"] if span["is_primary"]), None)
            file, row, column = member.as_posix(), 0, 0
            if span:
                path = Path(span["file_name"])
                if path.is_relative_to(root):
                    path = path.relative_to(root)
                file = path.as_posix()
                row, column = span["line_start"], span["column_start"]
            # Cargo can report the same source location through both lib and lib-test.
            warnings[(member.as_posix(), file, lint, message["message"])].add((row, column))
    if not success:
        raise ValueError(f"{log}: no successful Cargo build result")
    return warnings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base_root", type=Path)
    parser.add_argument("base_log", type=Path)
    parser.add_argument("current_root", type=Path)
    parser.add_argument("current_log", type=Path)
    args = parser.parse_args()
    try:
        base = diagnostics(args.base_root.resolve(), args.base_log)
        current = diagnostics(args.current_root.resolve(), args.current_log)
    except (OSError, ValueError, KeyError) as error:
        parser.exit(2, f"Unable to compare Clippy diagnostics: {error}\n")

    regressions = 0
    for key, locations in sorted(current.items()):
        excess = len(locations) - len(base.get(key, ()))
        if excess > 0:
            _, file, lint, message = key
            lines = ", ".join(str(line) for line in sorted({row for row, _ in locations if row}))
            context = f" (current lines: {lines})" if lines else ""
            print(f"{file}: {lint}: {message} (+{excess}){context}")
            regressions += excess
    print(f"Clippy: {regressions} new warning occurrence(s) in workspace code.")
    return int(regressions > 0)


if __name__ == "__main__":
    raise SystemExit(main())
