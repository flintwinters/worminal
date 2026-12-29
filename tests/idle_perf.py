"""Measure quiet terminal owners independently of the shell processes they host."""
import json
import sys
import time

from Xlib import display
from perf_metrics import main_cpu_time, memory, workspace_pid
from runtime import CHECKS
from visible_latency import launch, painted_since, seed_tabs, stop
from x11 import isolated_display, private_session


def measure(trials, tabs, seconds):
    with isolated_display() as env, (CHECKS / "idle-perf.log").open("wb") as log:
        env = private_session(env, "idle-perf")
        env.update(XDG_STATE_HOME=str(CHECKS / "idle-perf/state"), GDK_BACKEND="x11",
                   WORMINAL_TRACE_TIMING="1")
        connection = display.Display(env["DISPLAY"])
        owner = None
        try:
            owner, _, _ = launch(env, connection, "Idle", log)
            seed_tabs(env, connection, tabs - 1, log, existing_tabs=1)
            owners = {"gui": owner.pid, "daemon": workspace_pid(env)}
            time.sleep(1)
            if not painted_since(log, 0):
                raise RuntimeError("Missing initial paint")
            for _ in range(trials):
                offset = log.tell()
                before = {name: main_cpu_time(pid) for name, pid in owners.items()}
                start = time.monotonic()
                time.sleep(seconds)
                elapsed = time.monotonic() - start
                row = {f"{name}_cpu_ms_per_second": 1000 * (main_cpu_time(pid) - before[name]) / elapsed
                       for name, pid in owners.items()}
                row["terminal_paints"] = painted_since(log, offset)
                for name, pid in owners.items():
                    usage = memory({pid})
                    if not usage["anonymous_kib"] or row[f"{name}_cpu_ms_per_second"] < 0:
                        raise RuntimeError(f"Missing {name} measurements")
                    for key in ("rss_kib", "pss_kib", "anonymous_kib"):
                        row[f"{name}_{key}"] = usage[key]
                yield row
        finally:
            if owner:
                stop(owner)
            connection.close()


if __name__ == "__main__":
    print(json.dumps(list(measure(*map(int, sys.argv[1:])))))
