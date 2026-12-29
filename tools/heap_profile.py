"""Request and symbolize a sealed jemalloc snapshot from a live local owner."""
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile
import time

from tools import linux
from tools.paths import CHECKS


def descriptor(pid, name):
    for entry in Path(f"/proc/{pid}/fd").iterdir():
        try:
            if os.readlink(entry) == f"/memfd:worminal-heap-{name} (deleted)":
                with entry.open("rb") as handle:
                    if linux.sealed(handle):
                        return os.fstat(handle.fileno()).st_ino, handle.read()
        except FileNotFoundError:
            continue
    return None, None


def capture(pid):
    previous, _ = descriptor(pid, "profile")
    if descriptor(pid, "request")[0] is None:
        raise RuntimeError(f"PID {pid} has no heap profiler enabled")
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        inode, data = descriptor(pid, "profile")
        if inode and inode != previous:
            with tempfile.NamedTemporaryFile(dir=CHECKS, prefix=f"worminald-{pid}-", suffix=".heap",
                                             delete=False) as snapshot:
                raw, stats = data.rstrip().rsplit(b"\n", 1)
                snapshot.write(raw + b"\n")
                return Path(snapshot.name), json.loads(stats)
        time.sleep(.02)
    raise TimeoutError(f"PID {pid} did not return a sealed heap profile")


def report(pid):
    snapshot, stats = capture(pid)
    lines = snapshot.read_text(errors="replace").splitlines()
    interval = int(lines[0].removeprefix("heap_v2/"))
    executable = Path(f"/proc/{pid}/exe")
    mappings = [line.split(maxsplit=5) for line in lines[lines.index("MAPPED_LIBRARIES:") + 1:]]
    inode = executable.stat().st_ino
    regions = [fields for fields in mappings if len(fields) == 6 and int(fields[4]) == inode]
    base = int(regions[0][0].split("-")[0], 16)
    start, end = (int(x, 16) for x in next(row[0] for row in regions if "x" in row[1]).split("-"))
    samples = []
    addresses = set()
    for index, line in enumerate(lines):
        if not line.startswith("@ "):
            continue
        frames = (int(value, 16) for value in line.split()[1:])
        stack = [pc - base - 1 for pc in frames if start <= pc < end]
        addresses.update(stack)
        fields = lines[index + 1].split()
        count, size = int(fields[1].rstrip(":")), int(fields[2])
        if count and size:
            estimate = round(size / -math.expm1(-size / count / interval))
            samples.append((estimate, stack))
    pcs = sorted(addresses)
    names = subprocess.check_output(["addr2line", "-Cfe", executable],
                                    input="".join(f"{pc:x}\n" for pc in pcs), text=True).splitlines()[::2]
    symbols = dict(zip(pcs, names, strict=True))
    stacks = [{"estimated_bytes": size, "stack": [symbols[pc] for pc in stack]}
              for size, stack in sorted(samples, reverse=True)]
    return {"pid": pid, "profile": str(snapshot), "sample_interval": interval, "allocator_bytes": stats,
            "estimated_bytes": sum(size for size, _ in samples), "stacks": stacks}
