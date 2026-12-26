#!/usr/bin/env python3
"""The other program, for scenarios that copy and paste.

    clipboard.py copy TEXT        copy TEXT
    clipboard.py expect TEXT      wait until TEXT is what is pasted
    clipboard.py hang TEXT        copy TEXT, but never send it to who pastes it

`copy` and `expect` take --primary, for the primary selection, and
--repeat N, to have TEXT N times.

It uses wl-clipboard, on the clipboard of the compositor that WAYLAND_DISPLAY
names. In a scenario's `exec` step, that is the scenario's own. So that the
clipboard of a desktop is never touched, it only runs there.
"""

import argparse
import os
import signal
import subprocess
import sys
import time

# How long `hang` keeps the clipboard. Longer than a scenario needs it.
HANG_SECONDS = 20


def paste(options):
    result = subprocess.run(["wl-paste", "--no-newline", *options], capture_output=True, timeout=5)
    return result.stdout.decode()


def wait_for(text, options, timeout):
    deadline = time.monotonic() + timeout
    while (pasted := paste(options)) != text:
        if time.monotonic() > deadline:
            sys.exit(f"pasted {len(pasted)} characters: {pasted[:80]!r}")
        time.sleep(0.05)


def hang(text):
    """Stops the program that has the clipboard: what pastes from it gets
    neither the text nor an error."""
    ready, started = os.pipe()
    if os.fork():
        os.close(started)
        if os.read(ready, 1) != b"1":
            sys.exit("wl-copy did not copy")
        return

    # In the background, to not leave a stopped process behind.
    os.setsid()
    null = os.open(os.devnull, os.O_RDWR)
    for fd in range(3):
        os.dup2(null, fd)
    wl_copy = subprocess.Popen(["wl-copy", "--foreground", text])
    try:
        wait_for(text, [], timeout=5)
        wl_copy.send_signal(signal.SIGSTOP)
        os.write(started, b"1")
        os.close(started)
        time.sleep(HANG_SECONDS)
    finally:
        wl_copy.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("command", choices=["copy", "expect", "hang"])
    parser.add_argument("text")
    parser.add_argument("--primary", action="store_true", help="use the primary selection")
    parser.add_argument("--repeat", type=int, default=1, metavar="N", help="the text, N times")
    args = parser.parse_args()
    if "WAYTAPE_RUN_DIR" not in os.environ:
        sys.exit("only for `exec` steps of a scenario: this would use the clipboard of the desktop")

    options = ["--primary"] if args.primary else []
    text = args.text * args.repeat
    if args.command == "hang":
        hang(text)
    elif args.command == "expect":
        wait_for(text, options, timeout=3)
    else:
        # It stays in the background, and would keep the step's output open.
        subprocess.run(
            ["wl-copy", *options], input=text.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True
        )
        wait_for(text, options, timeout=3)


if __name__ == "__main__":
    main()
