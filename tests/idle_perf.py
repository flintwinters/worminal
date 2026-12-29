"""Measure quiet terminal owners independently of the shell processes they host."""
import json
import sys
import time

from Xlib import display
from perf_metrics import main_cpu_time, memory, workspace_pid
from runtime import CHECKS
from visible_latency import launch, painted_since, seed_tabs, stop
from x11 import isolated_display, private_session


def measure(tabs, seconds):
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
            offset = log.tell()
            if not painted_since(log, 0):
                raise RuntimeError("Missing initial paint")
            before = {name: main_cpu_time(pid) for name, pid in owners.items()}
            start = time.monotonic()
            time.sleep(seconds)
            elapsed = time.monotonic() - start
            cpu = {name: main_cpu_time(pid) - before[name] for name, pid in owners.items()}
            report = {"tabs": tabs, "seconds": elapsed, "terminal_paints": painted_since(log, offset)}
            for name, pid in owners.items():
                usage = memory({pid})
                if not usage["anonymous_kib"] or cpu[name] < 0:
                    raise RuntimeError(f"Missing {name} measurements")
                report[name] = {"main_cpu_ms_per_second": 1000 * cpu[name] / elapsed,
                                **{key: usage[key] for key in ("rss_kib", "pss_kib", "anonymous_kib")}}
            return report
        finally:
            if owner:
                stop(owner)
            connection.close()


if __name__ == "__main__":
    result = measure(int(sys.argv[1]), int(sys.argv[2]))
    output = json.dumps(result, indent=2)
    (CHECKS / f"idle-{result['tabs']}-tabs.json").write_text(output + "\n")
    print(output)
