"""Track both owners across repeated window resize cycles on a private display."""
import json
import sys
import time

from Xlib import display
from runtime import CHECKS
from perf_metrics import memory, workspace_processes
from visible_latency import launch, stop
from x11 import isolated_display


def main(cycles, history):
    with isolated_display() as env, (CHECKS / "resize-memory.log").open("wb") as log:
        env.update(GDK_BACKEND="x11", WORMINAL_TRACE_TIMING="1", WORMINAL_TEST_RESIZE_LINES=history)
        connection = display.Display(env["DISPLAY"])
        owner = None
        try:
            owner, window, _ = launch(env, connection, "Resize memory", log)
            workspace = workspace_processes(env)
            window.configure(width=1000, height=600)
            connection.sync()
            offset = 0
            for cycle in range(cycles + 1):
                if cycle:
                    for step in [*range(20), *reversed(range(20))]:
                        window.configure(width=1000 + step * 96, height=600 + step * 45)
                        connection.sync()
                        time.sleep(.02)
                time.sleep(.25)
                with open(log.name, "rb") as trace:
                    trace.seek(offset)
                    frames = trace.read().count(b"worminal-timing frame ")
                    offset = trace.tell()
                if cycle and not frames:
                    raise RuntimeError("Resize cycle produced no terminal frames")
                print(json.dumps({"cycle": cycle, "frames": frames,
                                  "frontend": memory({owner.pid}),
                                  "workspace": memory(workspace)}), flush=True)
        finally:
            if owner:
                stop(owner)
            connection.close()


if __name__ == "__main__":
    main(int(sys.argv[1]), sys.argv[2])
