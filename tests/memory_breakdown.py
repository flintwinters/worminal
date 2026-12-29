"""Compare quiet owners with a separate GTK reference process on private Xvfb."""
import json
import select
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

from Xlib import display
from perf_metrics import memory, workspace_pid
from runtime import CHECKS, ROOT
from visible_latency import launch, seed_tabs, stop
from x11 import isolated_display, private_session


def breakdown(pid):
    anonymous = Counter()
    resident = Counter()
    for line in Path(f"/proc/{pid}/smaps").read_text().splitlines():
        fields = line.split(maxsplit=5)
        if "-" in fields[0]:
            name = fields[5] if len(fields) == 6 else "[unnamed]"
        elif fields[0] == "Anonymous:":
            anonymous[name] += int(fields[1])
        elif fields[0] == "Rss:":
            resident[name] += int(fields[1])
    usage = memory({pid})
    return dict(rss_kib=sum(resident.values()), pss_kib=usage["pss_kib"], anonymous_kib=sum(anonymous.values()),
                anonymous_by_mapping_kib=dict((+anonymous).most_common()),
                resident_by_mapping_kib=dict((+resident).most_common()))


def reference(env, log):
    samples = {}
    with subprocess.Popen([ROOT / "build/gtk_memory"], env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=log) as probe:
        try:
            for stage in ("gtk_init", "window_created", "empty_window", "label_window"):
                if not select.select([probe.stdout], [], [], 10)[0] or \
                        probe.stdout.readline().decode().strip() != stage:
                    raise RuntimeError(f"Missing GTK reference stage {stage}")
                samples[stage] = memory({probe.pid})["anonymous_kib"]
                probe.stdin.write(b"\n")
                probe.stdin.flush()
            if probe.wait(timeout=5):
                raise RuntimeError("GTK reference failed")
        finally:
            stop(probe)
    return samples


def measure(tabs, disable_gl):
    name = "memory-no-gl" if disable_gl else "memory-default"
    with isolated_display() as env, (CHECKS / f"{name}.log").open("wb") as log:
        env = private_session(env, "memory-breakdown")
        env.update(XDG_STATE_HOME=str(CHECKS / "memory-breakdown/state"), GDK_BACKEND="x11",
                   WORMINAL_TRACE_TIMING="1")
        env.pop("GDK_GL", None)
        if disable_gl:
            env["GDK_GL"] = "disable"
        result = {"gtk_reference_anonymous_kib": reference(env, log), "tabs": {}}
        connection = display.Display(env["DISPLAY"])
        owner = None
        try:
            owner, _, _ = launch(env, connection, "Memory", log)
            daemon = workspace_pid(env)
            for count in dict.fromkeys((1, tabs)):
                seed_tabs(env, connection, count - 1, log, existing_tabs=1)
                time.sleep(1)
                result["tabs"][str(count)] = dict(gui=breakdown(owner.pid), daemon=breakdown(daemon))
        finally:
            if owner:
                stop(owner)
            connection.close()
        return result


if __name__ == "__main__":
    report = {mode: measure(int(sys.argv[1]), mode == "disable") for mode in ("default", "disable")}
    path = CHECKS / "memory-breakdown.json"
    path.write_text(json.dumps(report, indent=2) + "\n")
    print(path.relative_to(ROOT))
    for samples in report.values():
        for owners in samples["tabs"].values():
            for usage in owners.values():
                for key in ("resident_by_mapping_kib", "anonymous_by_mapping_kib"):
                    del usage[key]
    print(json.dumps(report, indent=2))
