"""Sanitized public C engine boundaries, ownership separation and Rust wrappers."""
import json
import os
import platform
import subprocess

from tools import build, daemon_perf
from tools.paths import CHECKS


def check_resize_retention():
    libc, version = platform.libc_ver()
    if libc != "glibc" or tuple(map(int, version.split(".")[:2])) < (2, 33):
        return
    rows = daemon_perf.heap_trials(("glibc", "fixed"))
    (CHECKS / "resize-retention.json").write_text(json.dumps(rows, indent=2) + "\n")
    settled = {mode: {row["phase"]: row["anonymous"] for row in samples}["cycle_10"]
               for mode, samples in rows.items()}
    growth = settled["glibc"] - settled["fixed"]
    limit = 2 * 1024 * 1024
    print(json.dumps({"resize_growth_bytes": growth, "limit_bytes": limit}))
    if growth > limit:
        raise RuntimeError("Resize retention exceeded the fixed-size control by more than 2 MiB.")


def check():
    builder = build.Builder()
    builder.target("build/libworminal_engine.a")
    symbols = subprocess.check_output(["nm", "-u", "build/libworminal_engine.a"],
                                      cwd=build.ROOT, text=True)
    forbidden = {"read", "write", "close", "open", "fopen", "fwrite", "fprintf", "vfprintf", "putc",
                 "syslog", "clock_gettime", "gettimeofday", "fork", "vfork", "execve", "posix_spawn",
                 "waitpid", "waitid", "kill", "signal", "sigaction", "ioctl", "poll", "ppoll", "select",
                 "pselect", "socket", "connect", "accept", "bind", "listen", "pipe", "pipe2", "openpty"}
    gui = ("gtk_", "gdk_", "pango_", "cairo_", "webkit_", "tsession", "tty", "xset", "xget", "xdraw",
           "xclip", "xbell")
    imports = {parts[-1] for line in symbols.splitlines() if len(parts := line.split()) == 2 and parts[0] == "U"}
    violations = {name for name in imports if name in forbidden or name.startswith(gui)}
    if violations:
        raise RuntimeError(f"Terminal engine imports application/OS operations: {sorted(violations)}")
    builder.target("build/engine_test")
    subprocess.run([str(build.ROOT / "build/engine_test")], cwd=build.ROOT,
                   env={**os.environ, "ASAN_OPTIONS": "detect_leaks=1"}, check=True)
    build.invoke(["cargo", "test", "--locked", "--quiet", "-p", "worminal-engine-sys",
                  "-p", "worminal-engine"])
    check_resize_retention()
    print("Engine: sanitizer boundaries and Rust wrapper OK")
    return 0
