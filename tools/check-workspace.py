#!/usr/bin/env python3
"""Check resolved workspace versions, crate boundaries and the contributor guide."""
import argparse
import json
import re
from pathlib import Path
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
START = "<!-- workspace-dependencies:start -->"
END = "<!-- workspace-dependencies:end -->"


def read_toml(path):
    with path.open("rb") as stream:
        return tomllib.load(stream)


def metadata(root):
    output = subprocess.check_output(
        ["cargo", "metadata", "--offline", "--locked", "--format-version", "1", "--no-deps"],
        cwd=root,
    )
    return json.loads(output)


def dependencies(packages):
    by_path = {Path(p["manifest_path"]).parent.resolve(): p["name"] for p in packages}
    return {
        p["name"]: {
            by_path[path]
            for dep in p["dependencies"]
            if dep["kind"] is None
            and dep.get("path")
            and (path := Path(dep["path"]).resolve()) in by_path
        }
        for p in packages
    }


def check_boundaries(graph, frontends):
    errors = []
    for name in sorted(graph):
        # A frontend may use shared crates but never another frontend.
        forbidden = set(frontends) - {name}
        if name == "pocket-snapshot":
            forbidden.update({"pocket-kernel", "pocket-gles", "pocket-library"})
        if name == "pocket-gles":
            forbidden.update({"pocket-cpu", "pocket-kernel"})
        # Also catch an indirect dependency introduced through an otherwise valid crate.
        seen = set()
        pending = [(name,)]
        while pending:
            chain = pending.pop()
            node = chain[-1]
            if node in seen:
                continue
            seen.add(node)
            if node in forbidden:
                errors.append("Forbidden dependency: " + " -> ".join(chain))
                continue
            pending.extend(chain + (dep,) for dep in sorted(graph[node]))
    return errors


def enabled_features(features, root):
    """Expand local Cargo feature aliases, including cycles."""
    seen = set()
    pending = [root]
    while pending:
        feature = pending.pop()
        if feature not in seen:
            seen.add(feature)
            pending.extend(features.get(feature, ()))
    return seen


def check_session_contract(graph, packages):
    """Keep the native session engine available in each standalone GUI build."""
    errors = []
    features = {package["name"]: package.get("features", {}) for package in packages}
    for gui in ("pocket-android-jni", "pocket-desktop"):
        if gui not in graph:
            continue
        if "pocket-session" not in graph[gui]:
            errors.append(f"{gui} must depend directly on pocket-session")
        elif "pocket-session/snapshots" not in enabled_features(features[gui], "unicorn"):
            errors.append(f"{gui}/unicorn must enable pocket-session/snapshots")
    if "pocket-session" in graph:
        session = features["pocket-session"]
        if "unicorn" not in enabled_features(session, "snapshots"):
            errors.append("pocket-session/snapshots must enable unicorn")
        if "pocket-core/unicorn" not in enabled_features(session, "unicorn"):
            errors.append("pocket-session/unicorn must enable pocket-core/unicorn")
    return errors


def render_graph(graph):
    lines = ["| Workspace package | Direct runtime dependencies |", "| --- | --- |"]
    for name, deps in sorted(graph.items()):
        targets = ", ".join(f"`{dep}`" for dep in sorted(deps)) or "None"
        lines.append(f"| `{name}` | {targets} |")
    return "\n".join(lines)


def check(root, data):
    packages = data["packages"]
    if not packages or {p["id"] for p in packages} != set(data["workspace_members"]):
        raise ValueError("Incomplete Cargo workspace metadata")
    expected = read_toml(root / "Cargo.toml")["workspace"]["package"]
    locked = {
        (p["name"], p["version"])
        for p in read_toml(root / "Cargo.lock")["package"]
        if "source" not in p
    }
    errors = []
    frontends = set()
    for package in packages:
        name = package["name"]
        manifest = Path(package["manifest_path"])
        if manifest.relative_to(root).parts[0] == "frontends":
            frontends.add(name)
        declared = read_toml(manifest)["package"]
        for field in ("version", "rust-version"):
            if (
                declared.get(field) != {"workspace": True}
                or package[field.replace("-", "_")] != expected[field]
            ):
                errors.append(f"{name} must inherit {field} {expected[field]}")
        if (name, expected["version"]) not in locked:
            errors.append(f"Cargo.lock is missing {name} {expected['version']}")
    graph = dependencies(packages)
    errors.extend(check_boundaries(graph, frontends))
    errors.extend(check_session_contract(graph, packages))
    return graph, errors


def check_records(source, guide):
    """Match the one-record-per-line KernelSnapshot macro to the published wire table."""
    block = source.partition("pub struct KernelSnapshot {")[2].split("\n}", 1)[0]
    fields = re.findall(r"^\s*(0x[\da-f]{4}),\s*(\d+)\s*=>\s*(\w+):\s*(.+);$", block, re.M)
    rows = re.findall(
        r"^\| `(0x[\da-f]{4})` \| (\d+) \| (Required|Optional) \| [^|]+ \| `(\w+)`", guide, re.M
    )
    if not fields or len(fields) != block.count("=>") or len(rows) != guide.count("| `0x"):
        raise ValueError("Unrecognized KernelSnapshot declaration or wire table row")
    expected = {}
    for key, version, name, definition in fields:
        if key in expected:
            raise ValueError(f"Duplicate snapshot field {key}")
        # A custom decoder is independent of the optional default expression.
        definition = re.sub(r",\s*decode\s*=\s*[\w:]+", "", definition)
        kind = "Optional" if "=" in definition else "Required"
        expected[key] = (version, kind, name)
    actual = {key: (version, kind, name) for key, version, kind, name in rows}
    if len(actual) != len(rows):
        raise ValueError("Duplicate snapshot table entry")
    return [
        f"docs/SNAPSHOT-WINCE-FORMAT.md {key}: expected {expected.get(key)}, found {actual.get(key)}"
        for key in sorted(expected.keys() | actual.keys())
        if expected.get(key) != actual.get(key)
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--print-table", action="store_true", help="print updated Markdown without writing files"
    )
    args = parser.parse_args()
    graph, errors = check(ROOT, metadata(ROOT))
    errors.extend(
        check_records(
            (ROOT / "crates/pocket-kernel/src/kernel_snapshot.rs").read_text(encoding="utf-8"),
            (ROOT / "docs/SNAPSHOT-WINCE-FORMAT.md").read_text(encoding="utf-8"),
        )
    )
    table = render_graph(graph)
    if args.print_table:
        print(table)
    else:
        guide = (ROOT / "docs/AGENTS.md").read_text(encoding="utf-8")
        if (
            guide.count(START) != 1
            or guide.count(END) != 1
            or f"{START}\n{table}\n{END}" not in guide
        ):
            errors.append(
                "Update docs/AGENTS.md with python3 tools/check-workspace.py --print-table"
            )
        print(
            f"Checked {len(graph)} packages and {sum(map(len, graph.values()))} dependency edges."
        )
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, KeyError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Cannot check workspace: {error}")
