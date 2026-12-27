#!/usr/bin/env python3
"""Check GIZBENCH reports and compare per-workload throughput. Python 3.10+."""
import argparse
import csv
from dataclasses import dataclass
from pathlib import Path
import re
import sys


DRIVER_PROBES = (
    "texture_single", "texture_dual", "state_static", "state_repeat",
    "state_texture", "state_matrix", "clear_color", "clear_depth", "clear_both",
    "swap_1", "swap_4", "swap_8", "swap_16",
)


def gpu_count(info):
    return 25 + len(DRIVER_PROBES) - (info["GLES"] == "CL") - (info["TEXTURE_UNITS"] == "1")


@dataclass(frozen=True)
class Case:
    unit: str
    work: int
    median: int
    spread: int  # (max - min) / median in parts per thousand


def uint(text):
    if not re.fullmatch(r"[0-9]{1,10}", text) or int(text) > 0xffffffff:
        raise ValueError(f"invalid 32-bit value {text!r}")
    return int(text)


def read_case(fields):
    if len(fields) != 18:
        raise ValueError("expected five samples and their summary")
    _, name, unit, *values = fields
    if not re.fullmatch(r"[a-z0-9_]+", name) or unit not in {
        "iter/s", "vector/s", "access/s", "KiB/s", "tri/s", "Kipixel/s", "frame/s"
    }:
        raise ValueError(f"invalid workload or unit for {name}")
    work, *samples, low, median, high, spread = map(uint, values)
    rates = []
    for count, us in zip(samples[::2], samples[1::2]):
        if not count or count > 16777216 or not 950000 <= us <= 60050000:
            raise ValueError(f"{name}: invalid count or duration")
        rates.append(count * work * 1000000 // us)
    rates.sort()
    if not median or (low, median, high) != (rates[0], rates[2], rates[4]):
        raise ValueError(f"{name}: inconsistent rates")
    if spread != (high - low) * 1000 // median:
        raise ValueError(f"{name}: inconsistent spread")
    return name, Case(unit, work, median, spread)


def check_pocketpc(info, cases):
    def size(key):
        return tuple(uint(info.get(key + suffix, "")) for suffix in ("_WIDTH", "_HEIGHT"))

    w, h = size("SURFACE")
    x, y = (240, 320) if h > w else (320, 240)
    if w < x or h < y or size("QVGA") != (x, y):
        raise ValueError("invalid QVGA viewport")
    vga = {k[4:]: v for k, v in cases.items() if k.startswith("vga_")}
    if w < 2*x or h < 2*y:
        if vga or info.get("VGA") != "unavailable" or {"VGA_WIDTH", "VGA_HEIGHT"} & info.keys():
            raise ValueError("VGA does not fit the surface")
        return 0
    if "VGA" in info or size("VGA") != (2*x, 2*y):
        raise ValueError("invalid VGA viewport")
    gpu = {k for k, v in cases.items() if not k.startswith("vga_") and
           (v.unit in {"tri/s", "Kipixel/s", "frame/s"} or k == "upload_256")}
    if len(gpu) != gpu_count(info) or gpu != vga.keys():
        raise ValueError("incomplete VGA workloads")
    for name, case in vga.items():
        base = cases[name]
        scale = 4 if base.unit == "Kipixel/s" else 1
        if case.unit != base.unit or case.work != scale * base.work:
            raise ValueError(f"{name}: inconsistent VGA workload")
    return len(vga)


def read_report(path):
    with path.open("rb") as stream:
        raw = stream.read(32769)
    if len(raw) > 32768 or not raw.startswith(b"GIZBENCH 1\r\n"):
        raise ValueError(f"{path}: invalid size or format")
    data, marker, check = raw.rpartition(b"CHECK ")
    checksum = 2166136261
    for byte in data:
        checksum = ((checksum ^ byte) * 16777619) & 0xffffffff
    if not marker or check != f"{checksum}\r\n".encode():
        raise ValueError(f"{path}: truncated or damaged report")

    info, cases = {}, {}
    lines = data.decode("ascii").splitlines()[1:]
    for line in lines:
        key, sep, value = line.partition(" ")
        if not sep or not value:
            raise ValueError(f"{path}: malformed record")
        if key == "CASE":
            name, case = read_case(line.split())
            if name in cases:
                raise ValueError(f"{path}: duplicate {name}")
            cases[name] = case
        elif key in ("ERROR", "FAIL"):
            raise ValueError(f"{path}: failed benchmark ({value})")
        elif key in info:
            raise ValueError(f"{path}: duplicate {key}")
        else:
            info[key] = value

    if not info.get("BUILD") or info.get("PACKAGE") not in {"SD", "PocketHLE", "PocketPC"}:
        raise ValueError(f"{path}: missing build or package identity")
    if info.get("GLES") not in {"CL", "CM"}:
        raise ValueError(f"{path}: missing GLES profile")
    lite = info["GLES"] == "CL"
    if lite != ("float_vertices" not in cases) or info.get("SKIP") != ("float_vertices" if lite else None):
        raise ValueError(f"{path}: inconsistent GLES coverage")
    units = uint(info.get("TEXTURE_UNITS", ""))
    if not units or str(units) != info["TEXTURE_UNITS"]:
        raise ValueError(f"{path}: invalid texture unit count")
    for name in DRIVER_PROBES:
        case = cases.get(name)
        if name == "texture_dual" and units == 1:
            if case:
                raise ValueError(f"{path}: dual texture on a single unit")
        elif not case or case.unit != "frame/s" or case.work != 8:
            raise ValueError(f"{path}: missing or invalid {name}")
    extra = check_pocketpc(info, cases) if info["PACKAGE"] == "PocketPC" else 0
    if len(cases) != 55 + gpu_count(info) + extra or lines[-1] != f"END {len(cases)}":
        raise ValueError(f"{path}: incomplete report")
    return info, cases


def compare(reference, candidate):
    left, a = reference
    right, b = candidate
    if left["BUILD"] != right["BUILD"]:
        raise ValueError("different benchmark revisions")
    # Compare the shared QVGA pass even if only one device supports VGA.
    if {n for n in a.keys() ^ b.keys() if not n.startswith("vga_")} - {"float_vertices", "texture_dual"}:
        raise ValueError("different workload sets")
    rows = []
    for name in dict.fromkeys([*a, *b]):
        if name not in a or name not in b:
            rows.append((name, (a.get(name) or b[name]).unit, "", "", "", "", "", "unsupported", "", ""))
            continue
        x, y = a[name], b[name]
        if (x.unit, x.work) != (y.unit, y.work):
            raise ValueError(f"{name}: different units or batch sizes")
        latency = ("", "")
        if name.startswith("chase_") and x.unit == "access/s":
            latency = (f"{1e9/x.median:.2f}", f"{1e9/y.median:.2f}")
        rows.append((name, x.unit, x.median, y.median, f"{100 * (y.median/x.median-1):+.2f}",
                     f"{x.spread/10:.1f}", f"{y.spread/10:.1f}",
                     "variable" if max(x.spread, y.spread) > 100 else "", *latency))
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    try:
        pair = [read_report(p) for p in (args.reference, args.candidate)]
        rows = compare(*pair)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    if pair[0][0].get("COMPILER") != pair[1][0].get("COMPILER"):
        print("Warning: compiler versions differ", file=sys.stderr)
    for info, _ in pair:
        print(info["PACKAGE"], info.get("GL_RENDERER", "?"), info.get("COMPILER", "?"),
              "timer fallbacks", info.get("QPC_FALLBACKS", "?"), file=sys.stderr)
    if any(pair[0][0].get(k) != pair[1][0].get(k) for k in ("SURFACE_WIDTH", "SURFACE_HEIGHT")):
        print("Different EGL surfaces: presentation costs may differ", file=sys.stderr)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("case", "unit", "reference", "candidate", "delta_pct",
                     "reference_range_pct", "candidate_range_pct", "note",
                     "reference_ns_per_access", "candidate_ns_per_access"))
    writer.writerows(rows)


if __name__ == "__main__":
    main()
