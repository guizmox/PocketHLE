"""Recreate an archived PNG or PPM capture sequence in a new directory."""

import argparse
import csv
import hashlib
from pathlib import Path
from shutil import copyfile


def restore(manifest, output):
    archive = manifest.parent
    with manifest.open(encoding="utf-8", newline="") as stream:
        entries = list(csv.DictReader(stream, delimiter="\t"))
    if not entries:
        raise ValueError("the manifest must list at least one frame")
    suffix = Path(entries[0]["frame"]).suffix
    if suffix not in {".png", ".ppm"}:
        raise ValueError("the manifest must list PNG or PPM frames")
    names = [f"frame_{index:06}{suffix}" for index in range(len(entries))]
    if [entry["frame"] for entry in entries] != names:
        raise ValueError("the manifest must list sequential frames in capture order")

    retained_hashes = {}
    for entry in entries:
        name = entry["canonical"]
        if name not in names:
            raise ValueError(f"invalid retained frame name: {name}")
        if name not in retained_hashes:
            frame = archive / name
            retained_hashes[name] = hashlib.sha256(frame.read_bytes()).hexdigest()
        if retained_hashes[name] != entry["sha256"]:
            raise ValueError(f"SHA-256 mismatch for {name}")

    output.mkdir()
    for entry in entries:
        copyfile(archive / entry["canonical"], output / entry["frame"])
    print(f"Restored {len(entries)} frames to {output}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path, help="TSV manifest beside the retained frames")
    parser.add_argument("output", type=Path, help="directory to create for the restored sequence")
    args = parser.parse_args()
    try:
        restore(args.manifest, args.output)
    except (OSError, ValueError, KeyError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
