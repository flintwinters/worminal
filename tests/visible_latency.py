"""Observe X server pixels after real key events; optional diagnostic startup traces.

Private Xvfb measures software presentation, not compositor/display scanout or
physical keyboard latency. The fixture uses a raw PTY, so every visible glyph
must travel through keyboard dispatch, daemon input/output, and GTK rendering.
"""
from runtime import CHECKS

from runtime import runtime_binary


import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import statistics
import shutil
import socket
import tempfile
import subprocess
import sys
import time

from Xlib import X, XK, display, error
from Xlib.ext import xtest
from rich.console import Console
from rich.table import Table

from x11 import close_window, input_method, isolated_display, selection
from perf_metrics import descendants, memory, startup_usage
from workspace_protocol import send, wait_kind

ROOT = Path(__file__).resolve().parent.parent
TIMEOUT = 10


def wait_for(probe):
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        value = probe()
        if value:
            return value
        time.sleep(.001)
    raise TimeoutError("No visible response within 10 seconds")


def find_window(connection, title):
    for window in connection.screen().root.query_tree().children:
        try:
            if selection(window)[1] == title and window.get_attributes().map_state == X.IsViewable:
                return window
        except error.BadWindow:
            continue  # A previous launch can finish closing after query_tree.
    return None


def image_bytes(image):
    # Xlib String8 decodes valid UTF-8 payloads, including ASCII-colored pixels.
    # Reverse that conversion before sampling or passing the buffer to Pillow.
    data = image.data
    return data.encode("utf-8") if isinstance(data, str) else data


def painted_since(log, offset):
    return sum(line.startswith(b"worminal-timing paint ")
               for line in Path(log.name).read_bytes()[offset:].splitlines())


def pixels(window):
    """The central quarter of the window's on-screen part, or None while a resize races the capture."""
    size = window.get_geometry()
    screen = window.display.info.roots[window.display.default_screen]
    origin = window.translate_coords(screen.root, 0, 0)  # The root origin in window coordinates.
    # X refuses images of off-screen areas, and windows sized from font metrics can exceed the private screen.
    width = min(size.width, screen.width_in_pixels + origin.x)
    height = min(size.height, screen.height_in_pixels + origin.y)
    try:
        return image_bytes(window.get_image(width // 4, height // 4, width // 2, height // 2,
                                            X.ZPixmap, 0xffffffff))
    except error.BadMatch:
        return None


INITIAL_COLOR = 0x112233


def saved_color(index):
    return 0x100000 + index


def ready(window, color=INITIAL_COLOR):
    size = window.get_geometry()
    data = image_bytes(window.get_image(size.width // 2, size.height // 2, 1, 1, X.ZPixmap, 0xffffffff))
    # A mapped window can still lack a readable pixel.
    if not data:
        return False
    return int.from_bytes(data, sys.byteorder) & 0xffffff == color


def capture_failure(window):
    try:
        from PIL import Image
        size = window.get_geometry()
        capture = window.get_image(0, 0, size.width, size.height, X.ZPixmap, 0xffffffff)
        Image.frombytes("RGB", (size.width, size.height), image_bytes(capture), "raw", "BGRX").save(
            CHECKS / "visible-latency-failure.png")
    except Exception:
        pass  # Preserve the original failure even if its window has disappeared.


def launch(env, connection, title, log, color=INITIAL_COLOR, history=False, master=None, cwd=None, prefix=()):
    started = time.monotonic_ns()
    command = [env.get("WORMINAL_TEST_REMOTE_ECHO", str(ROOT / "build/latency_echo")), "--color", f"{color:06x}",
               *(["--history"] if history else [])]
    if env.get("WORMINAL_LATENCY_SHELL"):
        command = [env["WORMINAL_LATENCY_SHELL"], "-i", "-c", 'exec "$@"', "worminal-latency", *command]
    process = subprocess.Popen([*prefix, env.get("WORMINAL_FRONTEND", str(runtime_binary("worminal"))),
                                "-g", "80x24", "-T", title,
                                *(["--master", master] if master else []), "-e", *command],
                               env=env, cwd=cwd, stdout=log, stderr=log)
    window = None
    try:
        window = wait_for(lambda: find_window(connection, title))
        mapped = time.monotonic_ns()
        wait_for(lambda: ready(window, color))
        visible = time.monotonic_ns()
        return process, window, {"map": (mapped - started) / 1e6, "ready": (visible - started) / 1e6}
    except BaseException as error:
        if window:
            capture_failure(window)
        stop(process)
        if not isinstance(error, Exception):
            raise
        raise RuntimeError(
            f"Launch failed: {title}, executable={process.args[0]}, status={process.returncode}") from error


def stop(process):
    if process.poll() is None:
        process.terminate()
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=3)


def typing(connection, window, count):
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    connection.sync()
    def press(symbol):
        key = connection.keysym_to_keycode(symbol)
        xtest.fake_input(connection, X.KeyPress, key)
        xtest.fake_input(connection, X.KeyRelease, key)
        connection.flush()

    # Font-driven geometry can still settle after the ready canvas first
    # appears. Calibrate exact expected images outside measured keystrokes;
    # a resize or unrelated repaint must not count as an echo response.
    expected = {}
    time.sleep(.05)
    for symbol in (XK.XK_m, XK.XK_W):
        before = wait_for(lambda: pixels(window))
        press(symbol)
        def changed():
            current = pixels(window)
            return current if current not in (None, before) else None
        try:
            expected[symbol] = wait_for(changed)
        except TimeoutError as error:
            capture_failure(window)
            raise RuntimeError(f"Calibration key produced no echo in {window.get_wm_name()!r}") from error
    if expected[XK.XK_m] == expected[XK.XK_W]:
        capture_failure(window)
        raise RuntimeError(f"Distinct calibration glyphs missing in {window.get_wm_name()!r}")
    for symbol in (XK.XK_m, XK.XK_W):
        press(symbol)
        wait_for(lambda: pixels(window) == expected[symbol])
    samples = []
    for index in range(count):
        symbol = XK.XK_W if index % 2 else XK.XK_m
        started = time.monotonic_ns()
        press(symbol)
        try:
            wait_for(lambda: pixels(window) == expected[symbol])
        except TimeoutError as error:
            capture_failure(window)
            raise RuntimeError(f"Typing failed at key {index}, window={window.get_wm_name()!r}") from error
        samples.append((time.monotonic_ns() - started) / 1e6)
    return samples


def startup_trace(log, offset):
    data = os.pread(log.fileno(), os.fstat(log.fileno()).st_size - offset, offset)
    points = []
    for line in data.splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[0] == b"worminal-timing":
            points.append((parts[1].decode(), int(parts[2])))
    origin = next((timestamp for name, timestamp in points if name == "main"), None)
    events, last = {}, {}
    for name, timestamp in points:
        # An existing owner's blink/paint may finish before the launcher enters main.
        if origin is not None and timestamp >= origin:
            events.setdefault(name, timestamp)
            last[name] = timestamp
    if "main" not in events:
        raise RuntimeError("Startup trace is missing the launcher's main event")
    result = {name: (value - events["main"]) / 1e6 for name, value in events.items() if name != "main"}
    result.update({f"last_{name}": (last[name] - events["main"]) / 1e6
                   for name in ("frame", "paint") if name in last})
    return result


# Pipeline order of a typed key's trace events: frontend send, daemon, shell echo, frontend import and paint.
TYPING_STAGES = ("input", "daemon-socket-read", "daemon-pty-write", "daemon-pty-read", "daemon-frame",
                 "daemon-socket-write", "link-read", "event", "imported", "frame", "update", "paint", "painted", "presented")


def typing_trace(log, offset):
    """Per-key elapsed time from GTK's key event to the first of each later stage. Daemon stages share the
    window's log and monotonic clock; time between pty-write and pty-read is the kernel PTY and shell echo."""
    data = os.pread(log.fileno(), os.fstat(log.fileno()).st_size - offset, offset)
    stages = {name: [] for name in TYPING_STAGES}
    started = None
    for line in data.splitlines():
        parts = line.split()
        if len(parts) != 3 or parts[0] != b"worminal-timing":
            continue
        name, timestamp = parts[1].decode(), int(parts[2])
        # An input method returns the key to GTK, so one press can reach the terminal twice.
        if name == "key" and (started is None or "input" in seen):
            started, seen = timestamp, set()
        elif started is not None and name in stages and name not in seen:
            seen.add(name)
            stages[name].append((timestamp - started) / 1e6)
    return {f"trace_key_to_{name}": values for name, values in stages.items() if values}


def sample_round(env, connection, label, trial, count, log, master=None):
    title = f"Latency {label} fresh {os.getpid()} {trial}"
    trace_offset = os.fstat(log.fileno()).st_size
    # Retained tabs must never satisfy a later launch readiness observation.
    color = 0x200000 + 2 * trial
    owner, window, timing = launch(env, connection, title, log, color=color, master=master)
    result = {f"fresh_{phase}": [value] for phase, value in timing.items()}
    try:
        if env.get("WORMINAL_TRACE_TIMING"):
            result.update({f"trace_{name}_from_main": [value]
                           for name, value in startup_trace(log, trace_offset).items()})
        startup = startup_usage(owner.pid) if env.get("WORMINAL_LATENCY_STARTUP_RESOURCES") else None
        if startup is not None and owner.pid not in {item["pid"] for item in startup["processes"]}:
            raise RuntimeError("Frontend disappeared from first-ready resource accounting")
        typing_offset = os.fstat(log.fileno()).st_size
        result["typing"] = typing(connection, window, count)
        if env.get("WORMINAL_TRACE_TIMING"):
            result.update(typing_trace(log, typing_offset))
        resources = memory(descendants(owner.pid))
        if startup is not None:
            resources["first_ready_usage"] = startup
        title = f"Latency {label} additional {os.getpid()} {trial}"
        trace_offset = os.fstat(log.fileno()).st_size
        child, _, timing = launch(env, connection, title, log, color=color + 1, master=master)
        try:
            result.update({f"additional_{phase}": [value] for phase, value in timing.items()})
            if env.get("WORMINAL_TRACE_TIMING"):
                result.update({f"additional_trace_{name}_from_main": [value]
                               for name, value in startup_trace(log, trace_offset).items()})
        finally:
            close_window(env, title)
            stop(child)
    finally:
        stop(owner)
    return result, resources


def summarize(samples):
    summaries = {}
    for name, values in samples.items():
        ordered = sorted(values)
        summaries[name] = {"n": len(values), "median": statistics.median(values),
                           "p95": ordered[(95 * len(values) + 99) // 100 - 1], "max": max(values)}
    return summaries


def seed_tabs(env, connection, count, log, master=None, labels=None, *, existing_tabs=0):
    """Launch service-owned tabs and close only windows opened here."""
    owner = None
    try:
        for index in range(count):
            title = f"Latency saved {os.getpid()} {index}"
            cwd = None
            if labels:
                cwd = labels / f"project-{index:05d}"
                cwd.mkdir(exist_ok=True)
            process, _, _ = launch(env, connection, title, log, color=saved_color(index), master=master, cwd=cwd)
            if owner is None and not existing_tabs:
                owner = process
            else:
                close_window(env, title)
                stop(process)
    finally:
        if owner:
            stop(owner)
    if count:
        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(3)
            peer.connect(f"\0worminal-workspace-v2-{os.getuid()}-{env['WORMINAL_SHARED_SOCKET_SCOPE']}")
            send(peer, 19, version=2)
            _, catalog = wait_kind(peer, 7, version=2)
            if len(catalog) < 12 or int.from_bytes(catalog[:4], "big") != count + existing_tabs:
                raise RuntimeError("Saved-tab fixture did not retain the requested number of PTYs")


def snapshot_revision(directory):
    revision = directory / 'revision'
    if revision.exists():
        return revision.read_text().strip()
    # The migration recovery capture stores the same provenance beside its build directory.
    return json.loads((directory.parent / 'manifest.json').read_text())['revision']


def snapshot(directory):
    directory.mkdir(parents=True, exist_ok=False)
    from runtime import RUST_FRONTEND_MODULE, RUST_BROWSER_MODULE
    from runtime import module_path
    for source in (runtime_binary('worminal'), runtime_binary('worminald'), module_path(RUST_FRONTEND_MODULE),
                   module_path(RUST_BROWSER_MODULE)):
        destination = directory / source.relative_to(ROOT / 'build')
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, destination)
    (directory / "revision").write_text(subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True))
    Console().print(f"Saved baseline: {directory}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trials", type=int, default=10)
    parser.add_argument("--keys", type=int, default=50)
    parser.add_argument("--saved-tabs", type=int, default=0)
    parser.add_argument("--varied-labels", action="store_true")
    parser.add_argument("--trace-startup", action="store_true")
    parser.add_argument("--shell", action="store_true")
    parser.add_argument("--startup-resources", action="store_true")
    parser.add_argument("--bridge-delay-ms", type=int)
    parser.add_argument("--real-master")
    parser.add_argument("--remote-echo")
    parser.add_argument("--input-method", choices=("none", "ibus"), default="none")
    parser.add_argument("--snapshot", type=Path)
    parser.add_argument("--compare", type=Path)
    args = parser.parse_args()
    if args.trials < 1 or args.keys < 1 or args.saved_tabs < 0:
        parser.error("--trials and --keys must be positive; --saved-tabs must be nonnegative")
    if args.saved_tabs > 0x100000:
        parser.error("--saved-tabs exceeds the unique RGB readiness-color capacity")
    if args.trials > 0x700000:
        parser.error("--trials exceeds the unique RGB readiness-color capacity")
    if args.bridge_delay_ms is not None and args.bridge_delay_ms < 0:
        parser.error("--bridge-delay-ms must be nonnegative")
    if args.real_master and (not args.remote_echo or args.saved_tabs or args.varied_labels):
        parser.error("--real-master requires --remote-echo and supports no saved/varied-label tabs")
    master = "preview-test" if args.bridge_delay_ms is not None or args.real_master else None
    if args.snapshot:
        snapshot(args.snapshot.resolve())
        return
    variants = {"candidate": runtime_binary("worminal")}
    if args.compare:
        baseline = runtime_binary("worminal", prefix=args.compare.resolve())
        if not baseline.is_file():
            parser.error("--compare must name a directory saved with --snapshot")
        variants["baseline"] = baseline
    checks = CHECKS
    checks.mkdir(parents=True, exist_ok=True)
    samples = {label: {} for label in variants}
    resources = {label: [] for label in variants}
    load_start = os.getloadavg()
    with ExitStack() as stack:
        # Register before displays so their private daemons exit before directory cleanup.
        labels = None
        if args.varied_labels:
            labels = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="latency-labels-", dir=checks)))
        contexts = {}
        for label, executable in variants.items():
            env = stack.enter_context(isolated_display())
            env.update(GDK_BACKEND="x11", WORMINAL_FRONTEND=str(executable))
            if args.input_method == "ibus":
                stack.enter_context(input_method(env))
            env.pop("WORMINAL_LATENCY_STARTUP_RESOURCES", None)
            if args.startup_resources:
                env["WORMINAL_LATENCY_STARTUP_RESOURCES"] = "1"
            env.pop("WORMINAL_LATENCY_SHELL", None)
            if args.shell:
                env["WORMINAL_LATENCY_SHELL"] = env.get("SHELL", "/bin/sh")
            env.pop("WORMINAL_TRACE_TIMING", None)
            if args.trace_startup:
                env["WORMINAL_TRACE_TIMING"] = "1"
            if master:
                env.update(PATH=str(ROOT / "tests/fixtures/preview-master") + os.pathsep + env["PATH"],
                           WORMINAL_TEST_DAEMON=str(executable.parent / "worminald"),
                           WORMINAL_TEST_BRIDGE_DELAY=f"{(args.bridge_delay_ms or 0) / 1000:.3f}")
            if args.real_master:
                env.update(WORMINAL_TEST_REAL_MASTER=args.real_master, WORMINAL_TEST_REMOTE_ECHO=args.remote_echo)
                scope = env["WORMINAL_SHARED_SOCKET_SCOPE"]
                stack.callback(subprocess.run, ["/usr/bin/ssh", "-T", "-o", "BatchMode=yes", args.real_master,
                               f"env WORMINAL_SHARED_SOCKET_SCOPE={scope} worminald --stop"],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20)
            connection = display.Display(env["DISPLAY"])
            stack.callback(connection.close)
            log_name = "visible-latency.log" if len(variants) == 1 else f"visible-latency-{label}.log"
            log = stack.enter_context((checks / log_name).open("w+b"))
            contexts[label] = env, connection, log
        for env, connection, log in contexts.values():
            seed_tabs(env, connection, args.saved_tabs, log, master=master, labels=labels)
        for trial in range(args.trials):
            # Alternate which version runs first to reduce scheduling/cache bias.
            order = list(variants)[::1 if trial % 2 == 0 else -1]
            for label in order:
                env, connection, log = contexts[label]
                result, usage = sample_round(env, connection, label, trial, args.keys, log, master=master)
                if master and usage["processes"] < 2:
                    raise RuntimeError("SSH bridge process was omitted from frontend resource accounting")
                resources[label].append(usage)
                for name, values in result.items():
                    samples[label].setdefault(name, []).extend(values)
    report = {"backend": "private Xvfb, 1024x768x24", "poll_interval_ms": 1,
              "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
              "cpu_count": os.cpu_count(), "saved_tabs": args.saved_tabs, "varied_labels": args.varied_labels,
              "readiness": "distinct seed, fresh and additional launch RGB identities",
              "startup_resources": args.startup_resources,
              "startup_resource_notes": "Observed frontend/helper lifetime CPU at first pixel readiness; "
                                        "process CPU counters have clock-tick granularity. "
                                        "Approximate VmHWM counters are not simultaneous peak RSS or PSS. "
                                        "Daemon-owned shell CPU/memory is excluded. "
                                        "Sampling occurs after readiness and can perturb later timings.",
              "transport": "real SSH" if args.real_master else "private SSH bridge fixture" if master else "local",
              "bridge_delay_ms": args.bridge_delay_ms, "input_method": args.input_method, "trace_startup": args.trace_startup,
              "interactive_shell": os.environ.get("SHELL", "/bin/sh") if args.shell else None,
              "frontend_memory_samples": resources,
              "load_start": load_start, "load_end": os.getloadavg(),
              "notes": "Fresh frontend with warm filesystem caches; "
                       "seeding or the first trial starts the private daemon. "
                       "Later trials retain earlier tabs and reuse that daemon. "
                       "Ready means native echo-fixture pixels. "
                       "Typing uses calibrated expected glyph images after unmeasured warm-up keys; "
                       "includes XTest dispatch, PTY round trip, GTK paint, and XGetImage observation. "
                       "Excludes physical keyboard, desktop compositor, and monitor scanout."}
    console = Console()
    summaries = {label: summarize(values) for label, values in samples.items()}
    table = Table(title="Visible latency on private Xvfb (milliseconds)")
    for column in ("Version", "Measurement", "n", "Median", "p95", "Max"):
        table.add_column(column)
    for label, values in summaries.items():
        for name, summary in values.items():
            table.add_row(label, name, str(summary["n"]),
                          *(f"{summary[key]:.2f}" for key in ("median", "p95", "max")))
    if args.compare:
        report["variants"] = {label: {"samples_ms": values, "summary_ms": summaries[label]}
                              for label, values in samples.items()}
        report["baseline_revision"] = snapshot_revision(args.compare)
        differences = {name: [a - b for a, b in zip(values, samples["baseline"][name])]
                       for name, values in samples["candidate"].items()
                       if name != "typing" and name in samples["baseline"]}
        report["paired_difference_ms"] = differences
        report["paired_summary_ms"] = summarize(differences)
        path = checks / "visible-latency-comparison.json"
    else:
        report.update(samples_ms=samples["candidate"], summary_ms=summaries["candidate"])
        path = checks / "visible-latency.json"
    path.write_text(json.dumps(report, indent=2) + "\n")
    console.print(table)
    for label, values in resources.items():
        console.print(f"{label} frontend PSS median: "
                      f"{statistics.median(value['pss_kib'] for value in values):.0f} KiB "
                      "(after typing, before additional window)")
    if args.compare:
        console.print("Paired median differences (candidate minus baseline; negative is faster):")
        for name, summary in report["paired_summary_ms"].items():
            console.print(f"  {name}: {summary['median']:+.2f} ms")
    console.print(report["notes"])
    if args.startup_resources:
        for label, values in resources.items():
            usage = [value["first_ready_usage"] for value in values]
            console.print(f"{label} first-ready frontend/helper CPU median: "
                          f"{statistics.median(item['cpu_ms'] for item in usage):.2f} ms; "
                          "sum of approximate per-process RSS high-water marks: "
                          f"{statistics.median(item['sum_approx_process_peak_rss_kib'] for item in usage):.0f} KiB")
        console.print("Resource samples follow fresh pixel readiness and can perturb subsequent timings. "
                      "RSS high-water counters are approximate and peaks need not coincide; "
                      "daemon-owned shell CPU/memory is excluded.")
    if args.shell:
        console.print(f"Interactive shell initialization: {report['interactive_shell']}; "
                      "the shell then execs the pixel/typing fixture.")
    if args.trace_startup:
        console.print("Diagnostic traces are cumulative from launcher main, include logging overhead, "
                      "and do not replace visible-pixel observations.")
    if master:
        console.print(f"Real SSH to {args.real_master}" if args.real_master else
                      f"Private SSH bridge fixture, {args.bridge_delay_ms} ms startup delay; no remote host.")
    console.print(f"Raw measurements: {path.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
