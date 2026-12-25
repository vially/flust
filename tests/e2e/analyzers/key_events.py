#!/usr/bin/env python3
"""Check that every key the app was told is down was released, once.

Reads the lines `probe: key down|repeat|up KEY ...` in `app.log` of a
waytape run. Fails on a key that goes down twice, repeats or goes up
without being down, or is still down at the end.

Run by waytape as an analyzer, or by hand with a run directory.
"""

import argparse
import os
import re
import sys
from pathlib import Path

EVENT = re.compile(r"probe: key (down|repeat|up) (.+ \(\w+)(, synthesized)?\)")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("run_dir", type=Path, nargs="?", default=os.environ.get("WAYTAPE_RUN_DIR"))
    args = parser.parse_args()
    if args.run_dir is None:
        parser.error("give a run directory, or run as a waytape analyzer")

    events, wrong, down = 0, [], set()
    for line in (args.run_dir / "app.log").read_text(errors="replace").splitlines():
        if not (match := EVENT.search(line)):
            continue
        events += 1
        kind, key = match[1], match[2]
        if (kind == "down") == (key in down):
            wrong.append(line)
        if kind == "down":
            down.add(key)
        elif kind == "up":
            down.discard(key)

    for line in wrong:
        print(f"out of turn: {line}")
    if down:
        print(f"never released: {', '.join(key + ')' for key in sorted(down))}")
    print(f"key events: {events}, out of turn: {len(wrong)}, never released: {len(down)}")
    return 1 if wrong or down or not events else 0


if __name__ == "__main__":
    sys.exit(main())
