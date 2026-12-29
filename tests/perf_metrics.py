"""Shared process-tree memory and CPU measurements for project benchmarks."""

import os
import socket
import time
from pathlib import Path


def workspace_processes(env):
    """Include the private workspace independently of how its launcher parents the daemon."""
    return descendants(workspace_pid(env))


def workspace_pid(env):
    from workspace_protocol import service_pid
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(3)
        peer.connect(f"\0worminal-workspace-v2-{os.getuid()}-{env['WORMINAL_SHARED_SOCKET_SCOPE']}")
        return service_pid(peer)


def descendants(pid):
    result = {pid}
    children = set()
    for thread in Path(f"/proc/{pid}/task").glob("*/children"):
        try:
            children.update(int(child) for child in thread.read_text().split())
        except (FileNotFoundError, ProcessLookupError):
            continue
    for child in children:
        result.update(descendants(child))
    return result


def memory(pids):
    """Sum resident, proportional and anonymous memory, with proportional totals by process name."""
    values = {"rss_kib": 0, "pss_kib": 0, "anonymous_kib": 0, "processes": 0, "pss_kib_by_name": {}}
    for pid in sorted(pids):
        try:
            lines = Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()
            name = Path(f"/proc/{pid}/comm").read_text().strip()
        except (FileNotFoundError, ProcessLookupError):
            continue
        values["processes"] += 1
        for line in lines:
            key, *parts = line.split()
            if key == "Rss:":
                values["rss_kib"] += int(parts[0])
            elif key == "Anonymous:":
                values["anonymous_kib"] += int(parts[0])
            elif key == "Pss:":
                values["pss_kib"] += int(parts[0])
                by_name = values["pss_kib_by_name"]
                by_name[name] = by_name.get(name, 0) + int(parts[0])
    return values


def _process_stat(pid):
    fields = Path(f"/proc/{pid}/stat").read_bytes().rsplit(b")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    return cpu, int(fields[19]), int(fields[17]), int(fields[20]) // 1024


def cpu_time(pid):
    return _process_stat(pid)[0]


def sample_resources(pids, seconds):
    """Count each surviving process once, including CPU spent in its worker threads."""
    initial = {}
    for pid in sorted(set(pids)):
        try:
            initial[pid] = _process_stat(pid), time.monotonic()
        except OSError:
            continue
    time.sleep(seconds)
    samples = {}
    for pid, ((before, start, _, _), when) in initial.items():
        try:
            usage = memory({pid})
            cpu, identity, threads, virtual = _process_stat(pid)
            elapsed = time.monotonic() - when
        except OSError:
            continue
        if identity == start and usage["processes"]:
            samples[pid] = dict(usage, cpu_percent=100 * (cpu - before) / elapsed,
                                threads=threads, virtual_kib=virtual)
    return samples


def main_thread_times(pid):
    """Main-thread runtime and runnable-queue wait in seconds (Linux schedstat)."""
    fields = Path(f"/proc/{pid}/schedstat").read_text().split()
    return int(fields[0]) / 1e9, int(fields[1]) / 1e9


def main_cpu_time(pid):
    """Main-thread scheduled runtime in seconds, from Linux's nanosecond counter."""
    return main_thread_times(pid)[0]


def startup_usage(pid):
    """Observed frontend/helper CPU and approximate process RSS high-water counters.

    Linux status VmHWM/VmRSS counters are approximate. Separate process peaks
    need not be simultaneous. See proc_pid_status(5); these are not peak PSS.
    Daemon-owned shells are outside this tree; this is not whole-app peak PSS.
    """
    processes = []
    for child in sorted(descendants(pid)):
        try:
            status = dict(line.split(":", 1) for line in Path(f"/proc/{child}/status").read_text().splitlines())
            if "VmHWM" not in status:
                continue  # An exited/reaped helper has no resident address space to sample.
            main_cpu, main_runqueue = main_thread_times(child)
            processes.append({"pid": child, "approx_rss_peak_kib": int(status["VmHWM"].split()[0]),
                              "rss_kib": int(status["VmRSS"].split()[0]),
                              "cpu_ms": cpu_time(child) * 1000,
                              "main_thread_cpu_ms": main_cpu * 1000,
                              "main_thread_runqueue_ms": main_runqueue * 1000})
        except (FileNotFoundError, ProcessLookupError):
            continue
    return {"processes": processes, "cpu_ms": sum(item["cpu_ms"] for item in processes),
            "main_thread_cpu_ms": sum(item["main_thread_cpu_ms"] for item in processes),
            "sum_approx_process_peak_rss_kib": sum(item["approx_rss_peak_kib"] for item in processes)}
