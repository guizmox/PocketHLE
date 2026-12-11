"""Keep the original Hotfield restoration command as a launcher."""

import argparse
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="directory to create for the restored files")
    args = parser.parse_args()
    archive = Path(__file__).resolve().parent
    return subprocess.call(
        [
            sys.executable,
            str(archive.parent / "restore-capture-series.py"),
            str(archive / "final-105-frames" / "manifest.tsv"),
            str(args.output),
        ]
    )


if __name__ == "__main__":
    sys.exit(main())
