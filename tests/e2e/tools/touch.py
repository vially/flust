#!/usr/bin/env python3
"""A touchscreen that does not exist, for scenarios to touch the app with.

    touch.py run [--no-frames] [--] ./app    run the app with a touchscreen

    touch.py down 0 100 200          put finger 0 down at 100,200
    touch.py move 0 110 200 1 50 60  move fingers 0 and 1, in one frame
    touch.py up 0 1                  lift them, in one frame
    touch.py tap 100 200             finger 0 down and up
    touch.py swipe 100 200 0 -150    finger 0 from 100,200, by 0,-150
    touch.py cancel                  the compositor takes the touches over
    touch.py unplug, touch.py plug   the seat loses its touchscreen, gets it back

sway has no way to be told about touches, and waytape none to send them. So
`run` stands between the app and the compositor, on a Wayland socket of its
own. It passes everything on, except that it tells the app that the seat has
a touchscreen, and answers for that one itself. What the app gets are the
messages a compositor would send, but the compositor knows nothing of them:
it does not focus a window that is touched, for example.

With --no-frames it never sends `wl_touch.frame`, as gamescope before 3.17.1.

Points are logical pixels of the window. That is the first one, or the one
that --window names: they count from 1 in the order they were opened, popups
included. A finger stays with the window it went down on.
"""

import argparse
import os
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

DISPLAY_ID = 1
TOUCH_CAPABILITY = 4
# wl_touch events
DOWN, UP, MOTION, FRAME, CANCEL = range(5)
FRAME_INTERVAL = 1 / 60


def message(object_id, opcode, *args):
    """A Wayland message with arguments of 4 bytes, as unsigned integers."""
    size = 8 + 4 * len(args)
    return struct.pack(f"=II{len(args)}I", object_id, size << 16 | opcode, *(arg & 0xFFFFFFFF for arg in args))


def fixed(value):
    return round(float(value) * 256)


class Client:
    """A connection of the app, and the one to the compositor behind it."""

    def __init__(self, app, compositor, frames):
        self.app, self.compositor, self.frames = app, compositor, frames
        # Held while something is written to the app.
        self.lock = threading.Lock()
        # The interfaces of the objects that matter here, by their id.
        self.objects = {}
        # The capabilities that the compositor gave each `wl_seat`.
        self.seats = {}
        self.plugged = True
        # The app's `wl_touch`es. The compositor has a `wl_callback` in the
        # place of each, until it has answered it.
        self.touches = set()
        self.callbacks = set()
        # The `wl_surface` of each `xdg_surface`, and the ones that are windows.
        self.surfaces = {}
        self.windows = []
        self.fingers = set()
        self.serial = 1_000_000

    def start(self):
        for args in (
            (self.app, self.compositor, self.from_app, threading.Lock()),
            (self.compositor, self.app, self.from_compositor, self.lock),
        ):
            threading.Thread(target=self.pump, args=args, daemon=True).start()

    def pump(self, source, target, handle, lock):
        """Passes messages on, each through `handle`, until one side is gone."""
        buffer, fds = b"", []
        try:
            while True:
                data, new_fds, _, _ = socket.recv_fds(source, 65536, 253)
                if not data:
                    break
                buffer += data
                fds += new_fds
                with lock:
                    out = b""
                    while len(buffer) >= 8:
                        object_id, word = struct.unpack_from("=II", buffer)
                        size, opcode = word >> 16, word & 0xFFFF
                        if len(buffer) < size:
                            break
                        out += handle(object_id, opcode, buffer[:size])
                        buffer = buffer[size:]
                    if out:
                        # File descriptors have to be there by the time their
                        # message is: they may come before it.
                        sent = socket.send_fds(target, [out], fds)
                        target.sendall(out[sent:])
                        for fd in fds:
                            os.close(fd)
                        fds = []
        except OSError:
            pass
        for end in (source, target):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def from_app(self, object_id, opcode, data):
        interface = self.objects.get(object_id)
        args = struct.unpack_from(f"={(len(data) - 8) // 4}I", data, 8)
        if object_id == DISPLAY_ID and opcode == 1:  # get_registry
            self.objects[args[0]] = "wl_registry"
        elif interface == "wl_registry":  # bind
            length = args[1]
            name = data[16 : 16 + length - 1].decode()
            self.objects[args[-1]] = name
        elif interface == "xdg_wm_base" and opcode == 2:  # get_xdg_surface
            self.objects[args[0]] = "xdg_surface"
            self.surfaces[args[0]] = args[1]
        elif interface == "xdg_surface" and opcode == 0:  # destroy
            surface = self.surfaces.pop(object_id)
            self.windows = [None if window == surface else window for window in self.windows]
        elif interface == "xdg_surface" and opcode in (1, 2):  # get_toplevel, get_popup
            self.windows.append(self.surfaces[object_id])
        elif interface == "wl_seat" and opcode == 2:  # get_touch
            self.objects[args[0]] = "wl_touch"
            self.touches.add(args[0])
            # The compositor would refuse it. It has to see the new id used
            # though, so it gets another request that makes an object.
            self.callbacks.add(args[0])
            return message(DISPLAY_ID, 0, args[0])  # sync
        elif interface == "wl_touch":  # release
            self.touches.discard(object_id)
            del self.objects[object_id]
            with self.lock:
                self.app.sendall(message(DISPLAY_ID, 1, object_id))  # delete_id
            return b""
        return data

    def from_compositor(self, object_id, opcode, data):
        if self.objects.get(object_id) == "wl_seat" and opcode == 0:  # capabilities
            (self.seats[object_id],) = struct.unpack_from("=I", data, 8)
            return self.capabilities(object_id)
        if object_id in self.callbacks:  # done
            return b""
        if object_id == DISPLAY_ID and opcode == 1:  # delete_id
            (deleted,) = struct.unpack_from("=I", data, 8)
            if deleted in self.callbacks:
                self.callbacks.discard(deleted)
                return b""
            self.objects.pop(deleted, None)
            self.seats.pop(deleted, None)
        return data

    def capabilities(self, seat):
        return message(seat, 0, self.seats[seat] | (TOUCH_CAPABILITY if self.plugged else 0))

    def next_serial(self):
        self.serial += 1
        return self.serial

    def send(self, *events):
        """Sends `wl_touch` events, each an opcode and its arguments."""
        with self.lock:
            for touch in self.touches:
                self.app.sendall(b"".join(message(touch, *event) for event in events))

    def command(self, command, args, window):
        """Does what one of the commands of this script says."""
        now = time.monotonic_ns() // 1_000_000
        frame = [(FRAME,)] if self.frames else []
        if command in ("plug", "unplug"):
            self.plugged = command == "plug"
            self.fingers.clear()
            with self.lock:
                self.app.sendall(b"".join(self.capabilities(seat) for seat in self.seats))
            return
        if not self.touches:
            raise ValueError("the app has not asked for the touchscreen")

        if command in ("down", "move"):
            points = list(zip(args[::3], args[1::3], args[2::3], strict=True))
            events = []
            for finger, x, y in points:
                finger = int(finger)
                if command == "down":
                    surface = self.windows[window - 1]
                    if surface is None:
                        raise ValueError(f"window {window} is closed")
                    self.fingers.add(finger)
                    events.append((DOWN, self.next_serial(), now, surface, finger, fixed(x), fixed(y)))
                elif finger in self.fingers:
                    events.append((MOTION, now, finger, fixed(x), fixed(y)))
                else:
                    raise ValueError(f"finger {finger} is not down")
            self.send(*events, *frame)
        elif command == "up":
            self.fingers -= {int(finger) for finger in args}
            self.send(*((UP, self.next_serial(), now, int(finger)) for finger in args), *frame)
        elif command == "cancel":
            self.fingers.clear()
            self.send((CANCEL,))
        elif command == "tap":
            self.command("down", [0, *args], window)
            time.sleep(0.05)
            self.command("up", [0], window)
        elif command == "swipe":
            x, y, dx, dy = map(float, args)
            steps = 20
            self.command("down", [0, x, y], window)
            for step in range(1, steps + 1):
                time.sleep(FRAME_INTERVAL)
                self.command("move", [0, x + dx * step / steps, y + dy * step / steps], window)
            # Held still for a moment, so that it is not a fling, and where
            # the list ends up is known.
            time.sleep(0.2)
            self.command("up", [0], window)


def socket_path(name):
    path = Path(os.environ["XDG_RUNTIME_DIR"], name)
    return str(path)


def control_path():
    return socket_path(os.environ["WAYLAND_DISPLAY"] + "-touch")


def accept_app(listener, frames, clients):
    while True:
        app, _ = listener.accept()
        compositor = socket.socket(socket.AF_UNIX)
        compositor.connect(socket_path(os.environ["WAYLAND_DISPLAY"]))
        client = Client(app, compositor, frames)
        clients.append(client)
        client.start()


def accept_commands(listener, clients):
    while True:
        connection, _ = listener.accept()
        with connection:
            command, window, *args = connection.recv(4096).decode().split()
            try:
                # Something the app uses may have a connection of its own.
                client = next(client for client in clients if client.windows)
                client.command(command, args, int(window))
                connection.sendall(b"ok")
            except StopIteration:
                connection.sendall(b"the app has no window")
            except (ValueError, IndexError, OSError) as error:
                connection.sendall(f"{type(error).__name__}: {error}".encode())


def run(command, frames):
    clients = []
    with tempfile.TemporaryDirectory(prefix="flust-e2e-") as directory:
        app_path = os.path.join(directory, "wayland")
        for path, accept, args in (
            (app_path, accept_app, (frames, clients)),
            (control_path(), accept_commands, (clients,)),
        ):
            listener = socket.socket(socket.AF_UNIX)
            listener.bind(path)
            listener.listen()
            threading.Thread(target=accept, args=(listener, *args), daemon=True).start()
        try:
            return subprocess.call(command, env=os.environ | {"WAYLAND_DISPLAY": app_path})
        finally:
            os.unlink(control_path())


def main():
    # By hand: the app has options of its own, and points can be negative.
    args = sys.argv[1:]
    if args and args[0] == "run":
        parser = argparse.ArgumentParser(prog="touch.py run")
        parser.add_argument("--no-frames", action="store_true")
        parser.add_argument("command", nargs=argparse.REMAINDER)
        args = parser.parse_args(args[1:])
        command = args.command[1:] if args.command[:1] == ["--"] else args.command
        sys.exit(run(command, not args.no_frames))

    window = "1"
    if "--window" in args:
        at = args.index("--window")
        window = args[at + 1]
        del args[at : at + 2]
    if not args or args[0] not in ("down", "move", "up", "tap", "swipe", "cancel", "plug", "unplug"):
        sys.exit(__doc__)
    with socket.socket(socket.AF_UNIX) as control:
        control.connect(control_path())
        control.sendall(" ".join([args[0], window, *args[1:]]).encode())
        answer = control.recv(4096).decode()
    if answer != "ok":
        sys.exit(answer or "the app is gone")


if __name__ == "__main__":
    main()
