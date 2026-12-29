"""Exercise the complete PTY-to-window title path without changing terminal cells."""
import json
import sys
import time

from runtime import CHECKS
from Xlib import X, XK, display
from interaction_perf import painted_since
from perf_metrics import main_cpu_time, memory, workspace_processes
from visible_latency import launch, pixels, stop, wait_for
from x11 import isolated_display, keypress


def measure(trials):
    with isolated_display() as env, (CHECKS / "catalog-perf.log").open("wb") as log:
        env.update(GDK_BACKEND="x11", WORMINAL_TRACE_TIMING="1",
                   WORMINAL_TEST_RESIZE_LINES="10000", WORMINAL_TEST_TITLES="1")
        connection = display.Display(env["DISPLAY"])
        owner = None
        try:
            owner, window, _ = launch(env, connection, "Catalog", log)
            window.set_input_focus(X.RevertToParent, X.CurrentTime)
            connection.sync()
            workspace = workspace_processes(env)
            sequence = 0

            def change_title():
                nonlocal sequence
                sequence += 1
                keypress(connection, XK.XK_x)
                wait_for(lambda: window.get_wm_name() == f"Catalog {sequence}")
                time.sleep(.025)

            time.sleep(.25)
            blank = pixels(window)
            for _ in range(5):
                change_title()
            canvas = wait_for(lambda: pixels(window))
            if blank == canvas or not painted_since(log, 0):
                raise RuntimeError("Missing terminal text or paint trace")
            initial = memory({owner.pid})["pss_kib"]
            for _ in range(trials):
                offset = log.tell()
                started = main_cpu_time(owner.pid)
                for _ in range(40):
                    change_title()
                cpu_ms = 1000 * (main_cpu_time(owner.pid) - started)
                if pixels(window) != canvas:
                    raise RuntimeError("Title changes modified the terminal canvas")
                frontend = memory({owner.pid})["pss_kib"]
                daemon = memory(workspace)["pss_kib_by_name"]["worminald"]
                if min(cpu_ms, frontend, daemon) <= 0:
                    raise RuntimeError("Missing CPU or memory measurements")
                yield dict(gui_cpu_ms=cpu_ms, terminal_paints=painted_since(log, offset),
                           gui_pss_kib=frontend, daemon_pss_kib=daemon,
                           gui_growth_kib=max(0, frontend - initial))
        finally:
            if owner:
                stop(owner)
            connection.close()


if __name__ == "__main__":
    print(json.dumps(list(measure(int(sys.argv[1])))))
