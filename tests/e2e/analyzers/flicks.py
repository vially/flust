#!/usr/bin/env python3
"""Check how fast a list goes on after it was flicked.

Reads `app.log` of a waytape run for what the probe app prints when it lets
go of its list, and fails unless there are as many flicks as --count says,
the first one forwards, the next one back and so on, each with about the
--speed of the finger, in logical pixels per second. --tolerance is how far
off it may be, in percent.

Run by waytape as an analyzer, or by hand with a run directory.
"""

import argparse
import os
import re
import sys
from pathlib import Path

LET_GO = re.compile(r"probe: list let go at speed (-?\d+)")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("run_dir", type=Path, nargs="?", default=os.environ.get("WAYTAPE_RUN_DIR"))
    parser.add_argument("--count", type=int, required=True)
    parser.add_argument("--speed", type=float, required=True)
    parser.add_argument("--tolerance", type=float, required=True, help="in percent")
    args = parser.parse_args()
    if args.run_dir is None:
        parser.error("give a run directory, or run as a waytape analyzer")

    log = (args.run_dir / "app.log").read_text(errors="replace")
    speeds = [int(speed) for speed in LET_GO.findall(log)]
    wrong = 0
    for i, speed in enumerate(speeds):
        expected = args.speed if i % 2 == 0 else -args.speed
        off = (speed / expected - 1) * 100
        verdict = "" if abs(off) <= args.tolerance else "  WRONG"
        wrong += bool(verdict)
        print(f"flick {i + 1}: {speed} instead of {expected:.0f}, {off:+.0f}%{verdict}")
    print(f"flicks: {len(speeds)} of {args.count}, {wrong} with a wrong speed")
    return 1 if wrong or len(speeds) != args.count else 0


if __name__ == "__main__":
    sys.exit(main())
