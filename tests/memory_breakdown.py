"""Compare quiet owners with GTK and direct X11 text on private Xvfb."""
import json
import select
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

from Xlib import X, XK, display
from perf_metrics import memory, workspace_pid
from runtime import CHECKS, ROOT
from visible_latency import INITIAL_COLOR, launch, ready, saved_color, seed_tabs, stop, wait_for
from x11 import isolated_display, keypress, private_session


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


def reference(env, log, program, stages):
    samples = {}
    with subprocess.Popen([ROOT / "build" / program], env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=log) as probe:
        try:
            for stage in stages:
                if not select.select([probe.stdout], [], [], 10)[0] or \
                        probe.stdout.readline().decode().strip() != stage:
                    raise RuntimeError(f"Missing {program} stage {stage}")
                samples[stage] = memory({probe.pid})["anonymous_kib"]
                probe.stdin.write(b"\n")
                probe.stdin.flush()
            if probe.wait(timeout=5):
                raise RuntimeError(f"{program} failed")
        finally:
            stop(probe)
    return samples


def sample(owner, daemon, log):
    log.flush()
    trace = Path(log.name).read_bytes()
    live = trace.count(b"worminal-timing terminal-created ") - trace.count(b"worminal-timing terminal-dropped ")
    if live != 1:
        raise RuntimeError(f"Expected one terminal view in the single remaining pane, found {live}")
    return dict(gui=dict(breakdown(owner.pid), terminal_views=live), daemon=breakdown(daemon))


def measure(tabs, allow_gl):
    name = "memory-gl" if allow_gl else "memory-default"
    with isolated_display() as env, (CHECKS / f"{name}.log").open("wb") as log:
        env = private_session(env, "memory-breakdown")
        env.update(XDG_STATE_HOME=str(CHECKS / "memory-breakdown/state"), GDK_BACKEND="x11",
                   WORMINAL_TRACE_TIMING="1")
        env.pop("GDK_GL", None)
        if allow_gl:
            env["GDK_GL"] = ""
        gtk_env = dict(env, GDK_GL=env.get("GDK_GL", "disable"))
        stages = ("gtk_init", "settings", "window_created", "empty_window", "label_window", "after_startup")
        result = {"gtk_reference_anonymous_kib": reference(gtk_env, log, "gtk_memory", stages), "tabs": {}}
        if not allow_gl:
            result["x11_reference_anonymous_kib"] = reference(env, log, "x11_memory", ("label_window",))
        connection = display.Display(env["DISPLAY"])
        owner = None
        try:
            owner, window, _ = launch(env, connection, "Memory", log)
            daemon = workspace_pid(env)
            for count in dict.fromkeys((1, tabs)):
                seed_tabs(env, connection, count - 1, log, existing_tabs=1)
                time.sleep(1)
                result["tabs"][str(count)] = sample(owner, daemon, log)
            if tabs > 1:
                window.set_input_focus(X.RevertToParent, X.CurrentTime)
                connection.sync()
                for index in range(tabs):
                    color = saved_color(index) if index < tabs - 1 else INITIAL_COLOR
                    keypress(connection, XK.XK_Control_L, XK.XK_Tab)
                    wait_for(lambda color=color: ready(window, color))
                time.sleep(1)
                result["tabs"]["after_cycle"] = sample(owner, daemon, log)
        finally:
            if owner:
                stop(owner)
            connection.close()
        return result


if __name__ == "__main__":
    report = {mode: measure(int(sys.argv[1]), mode == "gtk_default") for mode in ("default", "gtk_default")}
    path = CHECKS / "memory-breakdown.json"
    path.write_text(json.dumps(report, indent=2) + "\n")
    print(path.relative_to(ROOT))
    for samples in report.values():
        for owners in samples["tabs"].values():
            for usage in owners.values():
                for key in ("resident_by_mapping_kib", "anonymous_by_mapping_kib"):
                    del usage[key]
    print(json.dumps(report, indent=2))
