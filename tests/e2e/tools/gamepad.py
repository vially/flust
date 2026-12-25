#!/usr/bin/env python3
"""A virtual game controller, for scenarios to press buttons on.

    gamepad.py plug                 plug it in, until the app has exited
    gamepad.py press a dpad_right   press buttons, and hold them
    gamepad.py release a            release them
    gamepad.py tap a                press and release one after the other
    gamepad.py set left_x 1.0       move a stick or trigger (-1 to 1, 0 to 1)
    gamepad.py unplug               unplug it

It is an Xbox 360 controller that the kernel makes from what this script
writes to /dev/uinput. The whole machine sees it, not only the scenario's
session: the desktop, Steam and games that run get its buttons as well.

`plug` leaves a process behind that has the controller. The other commands
tell it what to do through a pipe in the run directory.
"""

import argparse
import fcntl
import os
import struct
import subprocess
import sys
import time
from pathlib import Path

EV_SYN, EV_KEY, EV_ABS = 0, 1, 3
UI_SET_EVBIT, UI_SET_KEYBIT, UI_SET_ABSBIT = 0x40045564, 0x40045565, 0x40045567
UI_DEV_SETUP, UI_ABS_SETUP = 0x405C5503, 0x401C5504
UI_DEV_CREATE, UI_DEV_DESTROY = 0x5501, 0x5502

# As the kernel's `xpad` driver reports them.
BUTTONS = {
    "a": 0x130, "b": 0x131, "x": 0x133, "y": 0x134, "l1": 0x136, "r1": 0x137,
    "select": 0x13A, "start": 0x13B, "mode": 0x13C, "l3": 0x13D, "r3": 0x13E,
}  # fmt: skip
STICK, TRIGGER, HAT = (-32768, 32767), (0, 255), (-1, 1)
AXES = {
    "left_x": (0x00, STICK), "left_y": (0x01, STICK), "l2": (0x02, TRIGGER),
    "right_x": (0x03, STICK), "right_y": (0x04, STICK), "r2": (0x05, TRIGGER),
    "hat_x": (0x10, HAT), "hat_y": (0x11, HAT),
}  # fmt: skip
DPAD = {
    "dpad_left": ("hat_x", -1), "dpad_right": ("hat_x", 1),
    "dpad_up": ("hat_y", -1), "dpad_down": ("hat_y", 1),
}  # fmt: skip


class Gamepad:
    def __init__(self):
        self.device = open("/dev/uinput", "wb", buffering=0)
        for event_type in (EV_KEY, EV_ABS):
            fcntl.ioctl(self.device, UI_SET_EVBIT, event_type)
        for code in BUTTONS.values():
            fcntl.ioctl(self.device, UI_SET_KEYBIT, code)
        for code, (low, high) in AXES.values():
            fcntl.ioctl(self.device, UI_SET_ABSBIT, code)
            fcntl.ioctl(self.device, UI_ABS_SETUP, struct.pack("=H2x6i", code, 0, low, high, 0, 0, 0))
        usb, vendor, product, version = 0x03, 0x045E, 0x028E, 0x0110
        setup = struct.pack("=4H80sI", usb, vendor, product, version, b"Flust E2E gamepad", 0)
        fcntl.ioctl(self.device, UI_DEV_SETUP, setup)
        fcntl.ioctl(self.device, UI_DEV_CREATE)

    def close(self):
        fcntl.ioctl(self.device, UI_DEV_DESTROY)
        self.device.close()

    def write(self, event_type, code, value):
        # The kernel fills in the time.
        self.device.write(struct.pack("llHHi", 0, 0, event_type, code, value))

    def button(self, name, pressed):
        if name in DPAD:
            axis, value = DPAD[name]
            self.write(EV_ABS, AXES[axis][0], value if pressed else 0)
        else:
            self.write(EV_KEY, BUTTONS[name], int(pressed))
        self.write(EV_SYN, 0, 0)

    def axis(self, name, value):
        code, (low, high) = AXES[name]
        self.write(EV_ABS, code, max(low, min(high, round(value * high))))
        self.write(EV_SYN, 0, 0)


def serve(pipe, app_pid):
    """Has the controller until it is unplugged, or the app is gone."""
    gamepad = Gamepad()
    # Opened for writing too, so that it does not end with the first writer.
    commands = os.fdopen(os.open(pipe, os.O_RDWR | os.O_NONBLOCK), "rb", buffering=0)
    try:
        while Path(f"/proc/{app_pid}").exists():
            for line in (commands.read() or b"").decode().splitlines():
                command, *args = line.split()
                if command == "unplug":
                    return
                if command == "set":
                    gamepad.axis(args[0], float(args[1]))
                    continue
                for name in args:
                    if command in ("press", "tap"):
                        gamepad.button(name, True)
                    if command == "tap":
                        time.sleep(0.05)
                    if command in ("release", "tap"):
                        gamepad.button(name, False)
            time.sleep(0.01)
    finally:
        gamepad.close()
        os.unlink(pipe)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("command", choices=["plug", "press", "release", "tap", "set", "unplug", "serve"])
    parser.add_argument("args", nargs="*")
    args = parser.parse_args()
    pipe = Path(os.environ["WAYTAPE_RUN_DIR"], "gamepad")
    app_pid = os.environ["WAYTAPE_APP_PID"]

    if args.command == "serve":
        serve(pipe, app_pid)
    elif args.command == "plug":
        if not os.access("/dev/uinput", os.W_OK):
            sys.exit("/dev/uinput is not writable: see tests/e2e/README.md")
        os.mkfifo(pipe)
        subprocess.Popen(
            [sys.executable, __file__, "serve"],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    else:
        known = {"set": AXES}.get(args.command, BUTTONS | DPAD)
        names = args.args[:1] if args.command == "set" else args.args
        if unknown := [name for name in names if name not in known]:
            sys.exit(f"unknown: {', '.join(unknown)}")
        with open(pipe, "w") as commands:
            print(args.command, *args.args, file=commands)


if __name__ == "__main__":
    main()
