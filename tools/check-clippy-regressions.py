#!/usr/bin/env python3
"""Compare completed Cargo Clippy JSON streams for first-party workspace code."""

import argparse
import json
from collections import defaultdict
from pathlib import Path


def relative(root, path):
    path = (root / path).resolve()
    return path.relative_to(root) if path.is_relative_to(root) else None


def diagnostics(root, log):
    warnings = defaultdict(set)
    finished = False
    workspace_seen = False
    with log.open(encoding="utf-8") as stream:
        for index, line in enumerate(stream, 1):
            event = json.loads(line)
            if finished or not isinstance(event, dict) or not isinstance(event.get("reason"), str):
                raise ValueError(f"{log}:{index}: unexpected Cargo event")
            reason = event["reason"]
            if reason == "build-finished":
                if event["success"] is not True:
                    raise ValueError(f"{log}: unsuccessful build")
                finished = True
                continue
            if reason not in ("compiler-message", "compiler-artifact"):
                continue
            if not isinstance(event["manifest_path"], str) or not event["manifest_path"]:
                raise ValueError(f"{log}:{index}: missing manifest")
            manifest = relative(root, event["manifest_path"])
            if (
                not manifest
                or not manifest.parts
                or manifest.parts[0] not in ("crates", "frontends")
            ):
                continue
            if manifest.name != "Cargo.toml":
                raise ValueError(f"{log}:{index}: invalid workspace manifest")
            workspace_seen = True
            if reason == "compiler-artifact":
                continue
            member = manifest.parent
            message = event["message"]
            code = message["code"]
            if message["level"] != "warning" or code is None:
                continue
            lint = code["code"]
            if not isinstance(lint, str) or not isinstance(message["message"], str):
                raise ValueError(f"{log}:{index}: invalid warning")
            if not lint.startswith("clippy::"):
                continue
            spans = message["spans"]
            if not isinstance(spans, list) or any(
                type(span["is_primary"]) is not bool for span in spans
            ):
                raise ValueError(f"{log}:{index}: invalid spans")
            primary = [span for span in spans if span["is_primary"]]
            # Deduplicate lib/lib-test repeats without dropping multi-site diagnostics.
            for span in primary or [None]:
                file, row, column = member.as_posix(), 0, 0
                if span:
                    path = Path(span["file_name"])
                    if not path.is_absolute() and path.parts[:1] not in (
                        ("crates",),
                        ("frontends",),
                    ):
                        path = member / path
                    file = (relative(root, path) or path).as_posix()
                    row, column = span["line_start"], span["column_start"]
                    if any(type(n) is not int or n < 0 for n in (row, column)):
                        raise ValueError(f"{log}:{index}: invalid source location")
                warnings[(member.as_posix(), file, lint, message["message"])].add((row, column))
    if not finished or not workspace_seen:
        raise ValueError(f"{log}: missing workspace output or final Cargo result")
    return warnings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base_root", type=Path)
    parser.add_argument("base_log", type=Path)
    parser.add_argument("current_root", type=Path)
    parser.add_argument("current_log", type=Path)
    parser.add_argument(
        "--advisory", action="store_true", help="Report new warnings without failing a push"
    )
    args = parser.parse_args()
    try:
        base = diagnostics(args.base_root.resolve(), args.base_log)
        current = diagnostics(args.current_root.resolve(), args.current_log)
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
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
    if args.advisory:
        print(f"Current workspace: {sum(map(len,current.values()))} Clippy warning occurrence(s).")
    return int(regressions > 0 and not args.advisory)


if __name__ == "__main__":
    raise SystemExit(main())
