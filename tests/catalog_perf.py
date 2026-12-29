"""Exercise the complete PTY-to-window title path without changing terminal cells."""
import json
import sys
import time

from runtime import CHECKS
from Xlib import X, XK, display
from perf_metrics import main_cpu_time, memory, workspace_pid
from visible_latency import launch, painted_since, pixels, stop, wait_for
from x11 import isolated_display, keypress, private_session


def measure(trials):
    with isolated_display() as env, (CHECKS / "catalog-perf.log").open("wb") as log:
        env = private_session(env, "catalog-perf")
        env.update(XDG_STATE_HOME=str(CHECKS / "catalog-perf/state"), GDK_BACKEND="x11", WORMINAL_TRACE_TIMING="1",
                   WORMINAL_TEST_RESIZE_LINES="10000", WORMINAL_TEST_TITLES="1")
        connection = display.Display(env["DISPLAY"])
        owner = None
        try:
            owner, window, _ = launch(env, connection, "Catalog", log)
            window.set_input_focus(X.RevertToParent, X.CurrentTime)
            connection.sync()
            daemon = workspace_pid(env)
            sequence = 0

            def change_title():
                nonlocal sequence
                sequence += 1
                keypress(connection, XK.XK_x)
                wait_for(lambda: window.get_wm_name() == f"Catalog {sequence}")
                time.sleep(.025)

            time.sleep(.25)
            blank = wait_for(lambda: pixels(window))
            for _ in range(5):
                change_title()
            canvas = wait_for(lambda: pixels(window))
            if blank == canvas or not painted_since(log, 0):
                raise RuntimeError("Missing terminal text or paint trace")
            owners = {"gui": owner.pid, "daemon": daemon}
            initial = {name: memory({pid})["anonymous_kib"] for name, pid in owners.items()}
            for _ in range(trials):
                offset = log.tell()
                started = {name: main_cpu_time(pid) for name, pid in owners.items()}
                for _ in range(40):
                    change_title()
                sample = {f"{name}_cpu_ms": 1000 * (main_cpu_time(pid) - started[name])
                          for name, pid in owners.items()}
                if pixels(window) != canvas:
                    raise RuntimeError("Title changes modified the terminal canvas")
                for name, pid in owners.items():
                    usage = memory({pid})
                    anonymous = usage["anonymous_kib"]
                    if min(sample[f"{name}_cpu_ms"], initial[name], anonymous, usage["pss_kib"]) <= 0:
                        raise RuntimeError(f"Missing {name} CPU or memory measurements")
                    sample[f"{name}_pss_kib"] = usage["pss_kib"]
                    sample[f"{name}_anonymous_kib"] = anonymous
                    sample[f"{name}_growth_kib"] = max(0, anonymous - initial[name])
                yield dict(sample, terminal_paints=painted_since(log, offset))
        finally:
            if owner:
                stop(owner)
            connection.close()


if __name__ == "__main__":
    print(json.dumps(list(measure(int(sys.argv[1])))))
