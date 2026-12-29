"""Check that title requests leave the window and terminal canvas unchanged."""
import json
import os
import select
import sys
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from runtime import CHECKS
from Xlib import X, XK, display
from perf_metrics import main_cpu_time, memory, workspace_pid
from visible_latency import launch, painted_since, pixels, stop, wait_for
from x11 import isolated_display, keypress, private_session


def measure(trials, pty_only):
    CHECKS.mkdir(parents=True, exist_ok=True)
    filename = "catalog-pty-perf.log" if pty_only else "catalog-perf.log"
    with (tempfile.TemporaryDirectory(dir=CHECKS) as directory, isolated_display() as env,
          ExitStack() as stack, (CHECKS / filename).open("wb") as log):
        env = private_session(env, "catalog-perf")
        env.update(XDG_STATE_HOME=str(CHECKS / "catalog-perf/state"), GDK_BACKEND="x11", WORMINAL_TRACE_TIMING="1",
                   WORMINAL_TEST_RESIZE_LINES="10000")
        connection = display.Display(env["DISPLAY"])
        stack.callback(connection.close)

        def fifo(name):
            path = Path(directory).resolve() / name
            os.mkfifo(path)
            env[name] = str(path)
            return stack.enter_context(path.open("r+b", buffering=0))

        ack = fifo("WORMINAL_TEST_TITLES")
        trigger = fifo("WORMINAL_TEST_TRIGGER") if pty_only else None
        owner = None
        try:
            owner, window, _ = launch(env, connection, "Catalog", log)
            window.set_input_focus(X.RevertToParent, X.CurrentTime)
            connection.sync()
            daemon = workspace_pid(env)

            def request_title():
                if trigger:
                    trigger.write(b"x")
                else:
                    keypress(connection, XK.XK_x)
                if not select.select([ack], [], [], 5)[0] or ack.read(1) != b"x":
                    raise RuntimeError("Missing terminal status reply after title request")
                time.sleep(.025)
                if window.get_wm_name() != "worminal":
                    raise RuntimeError("Window title changed")

            time.sleep(.25)
            blank = wait_for(lambda: pixels(window))
            for _ in range(5):
                request_title()
            canvas = wait_for(lambda: pixels(window))
            if blank == canvas or not painted_since(log, 0):
                raise RuntimeError("Missing terminal text or paint trace")
            owners = {"gui": owner.pid, "daemon": daemon}
            initial = {name: memory({pid})["anonymous_kib"] for name, pid in owners.items()}
            for _ in range(trials):
                offset = log.tell()
                started = {name: main_cpu_time(pid) for name, pid in owners.items()}
                for _ in range(40):
                    request_title()
                sample = {f"{name}_cpu_ms": 1000 * (main_cpu_time(pid) - started[name])
                          for name, pid in owners.items()}
                if pixels(window) != canvas:
                    raise RuntimeError("Title changes modified the terminal canvas")
                for name, pid in owners.items():
                    usage = memory({pid})
                    anonymous = usage["anonymous_kib"]
                    cpu = sample[f"{name}_cpu_ms"]
                    idle_allowed = pty_only and name == "gui"
                    if cpu < 0 or (not cpu and not idle_allowed) or min(initial[name], anonymous, usage["pss_kib"]) <= 0:
                        raise RuntimeError(f"Missing {name} CPU or memory measurements")
                    sample[f"{name}_pss_kib"] = usage["pss_kib"]
                    sample[f"{name}_anonymous_kib"] = anonymous
                    sample[f"{name}_growth_kib"] = max(0, anonymous - initial[name])
                yield dict(sample, terminal_paints=painted_since(log, offset))
        finally:
            if owner:
                stop(owner)


def benchmark(trials, pty_only):
    rows = list(measure(trials, pty_only))
    if not pty_only:
        for row, direct in zip(rows, measure(trials, True), strict=True):
            for metric in ("gui_cpu_ms", "daemon_cpu_ms", "terminal_paints"):
                row["pty_" + metric] = direct[metric]
    return rows


if __name__ == "__main__":
    print(json.dumps(benchmark(int(sys.argv[1]), "--pty-only" in sys.argv)))
