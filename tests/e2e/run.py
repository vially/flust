#!/usr/bin/env python3
"""Run the probe app's scenarios and print one line of results for each.

    tests/e2e/run.py                      # all of them, against Flust
    tests/e2e/run.py drag-edges steps     # some of them
    tests/e2e/run.py --reference          # against Flutter's GTK embedder
    tests/e2e/run.py --target surface     # rendering straight into the window (with Skia)
    tests/e2e/run.py --skia               # rendering with Skia instead of Impeller
    tests/e2e/run.py --repeat 5 storm     # five times, to catch what is rare
    tests/e2e/run.py --gamepad gamepad    # with a virtual game controller

The `gamepad` scenarios plug in a virtual game controller, which the whole
machine sees: the desktop, Steam and games that run get its buttons as well.
They are skipped without --gamepad.

The `windowing` scenarios run the app with windows of its own, which only
Flutter's master channel can build (see README.md); they are skipped while
it is not built.

Each scenario is a `waytape run`; its run directory is kept under
`.waytape/runs/<scenario>[-reference|-surface|-skia]`, replacing the previous
one (with --repeat, the last failed run of a scenario is the one kept).
Exits with 1 if any run failed.
"""

import argparse
import json
import shutil
import subprocess
import tempfile
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
# The scenarios for the probe app; the others run the template app.
SCENARIOS = [
    "startup",
    "startup-fullscreen",
    "drag-edges",
    "drag-speeds",
    "drag-animated",
    "steps",
    "storm",
    "states",
    "input",
    "hidden",
    "scale",
    "scale-change",
    "scale-fractional",
    "scale-change-fractional",
    "close",
    "exit",
    "windows",
    "windows-startup",
    "windows-semantics",
    "semantics",
    "shapes",
    "plugin",
    "clipboard",
    "keys",
    "touch",
    "touch-no-frames",
    "touch-flick",
    "touch-flick-no-times",
    "gamepad",
    "gamepad-off",
    "gamepad-ignored",
    "windowing",
    "windowing-state",
    "windowing-dialog",
    "windowing-popup",
    "windowing-touch",
]
# These read the app through the accessibility API of the desktop, which has
# to be switched on for that. They get a session of their own, so that
# nothing of the desktop of whoever runs this is touched.
PRIVATE_BUS = {"semantics", "windows-semantics"}
# They say nothing about the reference: `semantics` waits for what Flust
# logs, Flutter's own Linux embedder exits with code 0 whatever exit code
# the app asks for, which `exit` checks, the `windows` ones use Flust's
# test hook for windows, `startup-fullscreen` is about an option of Flust's
# runner, `plugin` about a plugin in Rust, `clipboard` checks that a copy that
# fails is reported, which Flutter's own Linux embedder does not do, `keys` that
# a key waits for the answer to the one before, which it does not do either, the
# `touch` ones count on how Flust numbers fingers, and Flutter's own Linux
# embedder does not read game controllers.
FLUST_ONLY = {"semantics", "exit", "windows", "windows-startup", "windows-semantics", "startup-fullscreen", "plugin"}
FLUST_ONLY |= {"clipboard", "keys"}
FLUST_ONLY |= {"touch", "touch-no-frames", "touch-flick", "touch-flick-no-times"}
# These plug in a virtual game controller, for the whole machine.
GAMEPAD = {"gamepad", "gamepad-off", "gamepad-ignored"}
FLUST_ONLY |= GAMEPAD
# These run the app with windows of its own, through Flutter's windowing API.
WINDOWING = {"windowing", "windowing-state", "windowing-dialog", "windowing-popup", "windowing-touch"}
FLUST_ONLY |= WINDOWING
# Windows that the app creates can not be drawn into straight: these only
# run with the framebuffer target.
FRAMEBUFFER_ONLY = {"windows", "windows-semantics"} | WINDOWING
WINDOWING_APP = HERE / "windowing-app/build/flust/debug/bundle/flust-e2e-windowing"
REFERENCE = HERE / "app/build/reference/build/linux/x64/debug/bundle/flust_e2e_probe"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("scenarios", nargs="*", default=SCENARIOS, metavar="scenario")
    parser.add_argument(
        "--reference",
        action="store_true",
        help="run Flutter's own Linux embedder (see build-reference.sh) instead of Flust",
    )
    parser.add_argument(
        "--target",
        choices=["framebuffer", "surface"],
        default="framebuffer",
        help="what Flust has the engine render into: a framebuffer that is then copied to the window "
        "(the default), or the window's surface itself, which only Skia can render into",
    )
    parser.add_argument(
        "--skia",
        action="store_true",
        help="have Flust render with Skia instead of Impeller",
    )
    parser.add_argument(
        "--gamepad",
        action="store_true",
        help="run the scenarios with a virtual game controller too, which the whole machine sees",
    )
    parser.add_argument("--repeat", type=int, default=1, metavar="N", help="run each scenario N times")
    args = parser.parse_args()
    if args.reference and args.target != "framebuffer":
        parser.error("--target is for Flust, not for the reference")
    if args.reference and args.skia:
        parser.error("--skia is for Flust, not for the reference")

    app = HERE / "app/build/flust/debug/bundle/flust-e2e-probe"
    build = "build-app.sh"
    if args.reference:
        app, build = REFERENCE, "build-reference.sh"
    if not app.exists():
        sys.exit(f"{app} is missing: run tests/e2e/{build} first")

    # The probe app renders into the window surface with Skia anyway.
    suffix = "-reference" if args.reference else "-surface" if args.target == "surface" else ""
    if args.skia and args.target != "surface":
        suffix += "-skia"
    runs = failed = 0
    for name in args.scenarios:
        if args.reference and name in FLUST_ONLY:
            print(f"SKIPPED {name}: not for the reference")
            continue
        if args.target == "surface" and name in FRAMEBUFFER_ONLY:
            print(f"SKIPPED {name}: not for the surface target")
            continue
        if name in GAMEPAD and not args.gamepad:
            print(f"SKIPPED {name}: the whole machine sees its virtual controller (--gamepad runs it)")
            continue
        if name in WINDOWING and not WINDOWING_APP.exists():
            print(f"SKIPPED {name}: the windowing app is not built (tests/e2e/build-app.sh windowing)")
            continue
        out = ROOT / ".waytape/runs" / (name + suffix)
        command = ["waytape", "run", str(HERE / "scenarios" / f"{name}.yaml"), "--quiet", "--out", str(out)]
        if args.reference:
            command += ["--app", str(app)]
        if args.target == "surface":
            command += ["--env", "PROBE_TARGET=surface"]
        if args.skia:
            command += ["--env", "PROBE_ENGINE_ARGS=--enable-impeller=false"]
        runtime_dir = None
        if name in PRIVATE_BUS:
            # A bus of its own is not enough to keep a scenario to itself:
            # - The accessibility bus has its socket in the runtime
            #   directory, under the same name as the one of the desktop. It
            #   takes the place of that one, and takes it along when it
            #   goes. So the scenario gets a runtime directory as well.
            # - It saves whether accessibility is on to the settings of the
            #   user, which are in a file. With this backend they are not.
            # - Its launcher starts `dbus-broker` by default, which only
            #   runs under systemd.
            runtime_dir = tempfile.mkdtemp(prefix="flust-e2e-")
            isolation = [
                f"XDG_RUNTIME_DIR={runtime_dir}",
                "GSETTINGS_BACKEND=memory",
                "ATSPI_DBUS_IMPLEMENTATION=dbus-daemon",
            ]
            command = ["env", *isolation, "dbus-run-session", "--", *command]

        for attempt in range(args.repeat):
            # Keep a failed run for inspection unless this one fails as well.
            scratch = out.with_name(out.name + ".new")
            shutil.rmtree(scratch, ignore_errors=True)
            command[command.index("--out") + 1] = str(scratch)
            subprocess.run(command, cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            runs += 1

            label = name + (f" [{attempt + 1}/{args.repeat}]" if args.repeat > 1 else "")
            try:
                report = json.loads((scratch / "report.json").read_text())
            except (OSError, ValueError):
                shown = " ".join(command).replace(str(scratch), str(out))
                print(f"FAILED  {label}: no report; run `{shown}` by hand")
                failed += 1
                continue
            notes = [
                f'step {step["index"]} ({step["step"]})' for step in report["steps"] if step["result"] == "failed"
            ]
            for analyzer in report["analyzers"]:
                if analyzer["exit_code"] != 0:
                    # "python3 ../analyzers/protocol.py --scale 2" -> "protocol"
                    script = next(word for word in analyzer["command"].split() if word.endswith(".py"))
                    notes.append(Path(script).stem)
            result = report["result"]
            print(f"{result.upper():7} {label}" + (": " + ", ".join(notes) if notes else ""), flush=True)

            kept_failure = out.exists() and json.loads((out / "report.json").read_text())["result"] != "passed"
            if result != "passed":
                failed += 1
            if result != "passed" or attempt == 0 or not kept_failure:
                shutil.rmtree(out, ignore_errors=True)
                scratch.rename(out)
            else:
                shutil.rmtree(scratch)

        if runtime_dir is not None:
            shutil.rmtree(runtime_dir, ignore_errors=True)

    print(f"{runs - failed} passed, {failed} failed; run directories in .waytape/runs/")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
