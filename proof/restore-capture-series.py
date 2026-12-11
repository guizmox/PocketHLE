"""Recreate an archived proof sequence or its byte-identical aliases."""

import argparse
import csv
import hashlib
from pathlib import Path, PurePosixPath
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


def proof_path(value):
    path = PurePosixPath(value)
    if (
        not path.parts
        or path.is_absolute()
        or ".." in path.parts
        or path.as_posix() != value
        or any(character in value for character in ("\\", ":"))
    ):
        raise ValueError(f"invalid proof path: {value}")
    return path


def restore_aliases(manifest, output):
    archive = manifest.parent.resolve()
    with manifest.open(encoding="utf-8", newline="") as stream:
        entries = list(csv.DictReader(stream, delimiter="\t"))
    if not entries:
        raise ValueError("the manifest must list at least one archived file")

    sources = {}
    copies = {}
    for entry in entries:
        original = proof_path(entry["original"])
        canonical = proof_path(entry["canonical"])
        source = (archive / canonical).resolve(strict=True)
        if archive not in source.parents or not source.is_file():
            raise ValueError(f"retained file outside the proof archive: {canonical}")
        if original == canonical or original in copies:
            raise ValueError(f"invalid or repeated archived path: {original}")
        if source not in sources:
            sources[source] = hashlib.sha256(source.read_bytes()).hexdigest()
        if sources[source] != entry["sha256"]:
            raise ValueError(f"SHA-256 mismatch for {canonical}")
        copies[original] = source

    output.mkdir()
    for original, source in copies.items():
        target = output / original
        target.parent.mkdir(parents=True, exist_ok=True)
        copyfile(source, target)
    print(f"Restored {len(copies)} archived files to {output}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--aliases", action="store_true", help="restore the capture alias manifest")
    parser.add_argument("manifest", type=Path, help="TSV capture manifest")
    parser.add_argument("output", type=Path, help="new directory for the restored files")
    args = parser.parse_args()
    try:
        restore_from_manifest = restore_aliases if args.aliases else restore
        restore_from_manifest(args.manifest, args.output)
    except (OSError, ValueError, KeyError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
