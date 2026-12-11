"""Recreate an archived proof sequence or its byte-identical aliases."""

import argparse
import csv
import hashlib
from pathlib import Path, PurePosixPath
from shutil import copyfile


PROOF_ROOT = Path(__file__).resolve().parent


def read_sequence(manifest, proof_root=PROOF_ROOT):
    archive = manifest.parent.resolve()
    proof_root = proof_root.resolve()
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

    hashes = {}
    files = {}
    for entry in entries:
        canonical = proof_path(entry["canonical"])
        if len(canonical.parts) == 1:
            if canonical.name not in names:
                raise ValueError(f"invalid retained frame name: {canonical}")
            source_root = archive
        else:
            if canonical.suffix != suffix:
                raise ValueError(f"invalid retained frame extension: {canonical}")
            source_root = proof_root
        files[Path(entry["frame"])] = checked_source(
            source_root, canonical, entry["sha256"], hashes
        )
    return files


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


def checked_source(archive, canonical, expected_hash, hashes):
    source = (archive / canonical).resolve(strict=True)
    if archive not in source.parents or not source.is_file():
        raise ValueError(f"retained file outside the proof archive: {canonical}")
    if source not in hashes:
        hashes[source] = hashlib.sha256(source.read_bytes()).hexdigest()
    if hashes[source] != expected_hash:
        raise ValueError(f"SHA-256 mismatch for {canonical}")
    return source


def read_aliases(manifest):
    archive = manifest.parent.resolve()
    with manifest.open(encoding="utf-8", newline="") as stream:
        entries = list(csv.DictReader(stream, delimiter="\t"))
    if not entries:
        raise ValueError("the manifest must list at least one archived file")

    hashes = {}
    files = {}
    for entry in entries:
        original = proof_path(entry["original"])
        canonical = proof_path(entry["canonical"])
        if original == canonical or original in files:
            raise ValueError(f"invalid or repeated archived path: {original}")
        files[original] = checked_source(archive, canonical, entry["sha256"], hashes)
    return files


def restore(files, output):
    output.mkdir()
    for original, source in files.items():
        target = output / original
        target.parent.mkdir(parents=True, exist_ok=True)
        copyfile(source, target)
    print(f"Restored {len(files)} files to {output}")


def verify_all(root):
    alias_manifest = root / "capture-aliases.tsv"
    sequences = sorted(set(root.rglob("*-frames.tsv")) | set(root.rglob("manifest.tsv")))
    manifests = [alias_manifest, *sequences]
    total = 0
    for manifest in manifests:
        try:
            entries = (
                read_aliases(manifest)
                if manifest == alias_manifest
                else read_sequence(manifest, proof_root=root)
            )
            total += len(entries)
        except (OSError, ValueError, KeyError) as error:
            raise ValueError(f"{manifest}: {error}") from error
    print(f"Verified {len(manifests)} manifests covering {total} files")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--aliases", action="store_true", help="restore the capture alias manifest")
    mode.add_argument("--verify-all", action="store_true", help="verify all proof manifests in place")
    parser.add_argument("manifest", type=Path, nargs="?", help="TSV capture manifest")
    parser.add_argument("output", type=Path, nargs="?", help="new directory for the restored files")
    args = parser.parse_args()
    if args.verify_all:
        if args.manifest is not None or args.output is not None:
            parser.error("--verify-all takes no positional arguments")
    elif args.manifest is None or args.output is None:
        parser.error("restoration requires a manifest and an output directory")

    try:
        if args.verify_all:
            verify_all(PROOF_ROOT)
        else:
            read_manifest = read_aliases if args.aliases else read_sequence
            restore(read_manifest(args.manifest), args.output)
    except (OSError, ValueError, KeyError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
