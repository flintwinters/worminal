"""Development commands and their default workflows."""

from contextlib import chdir
from enum import Enum
import json
import os
from pathlib import Path
import subprocess
import sys
import time

os.environ["PYTHONDONTWRITEBYTECODE"] = "1"

import typer

from tools import timing
from tools.paths import ROOT, CHECKS, runtime_binary
from tools import build as native_build
from tools.git_index import tracked_files
from tools.perf_check import IDLE_TABS, IDLE_SECONDS, measure_gui


builds = typer.Typer()
checks = typer.Typer()
setup = typer.Typer()
measure = typer.Typer(no_args_is_help=True, help="Measure performance and review timings.")
inspect = typer.Typer(no_args_is_help=True, help="Inspect installed files and live processes.")
updates = typer.Typer()

MAX_FILE_LINES = 1000
MAX_LINE_LENGTH = 120
TERMINAL_VIEW_TEST = "test_terminal_view.py"
# Checks own private virtual displays; none may draw on or inject into the developer's desktop.
DESKTOP_VARIABLES = ("DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY")


def prepare():
    os.chdir(ROOT)
    (CHECKS).mkdir(parents=True, exist_ok=True)
    for name in DESKTOP_VARIABLES:
        os.environ.pop(name, None)
    # A snap-packaged uv leaks its SNAP* confinement markers into every child; WebKit and GIO then
    # behave as if sandboxed and the browser checks fail. The checks run unconfined.
    for name in [name for name in os.environ if name.startswith("SNAP")]:
        os.environ.pop(name)


def run(args, *, env=None):
    # Maintenance checks must never read or overwrite the user's recovery recipes.
    private_env = {**(os.environ if env is None else env),
                   "XDG_STATE_HOME": str(CHECKS / "state")}
    # Every run also lands whole in a log, so a caller that truncates the stream can still read each failure.
    logs = CHECKS / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    slug = "-".join(part for part in sys.argv[1:] if part.replace("-", "").isalnum() and part[0] != "-")[:60] or "run"
    log = logs / f"{slug}-{time.strftime('%Y%m%dT%H%M%S')}.log"
    with timing.span(" ".join(str(part) for part in args)[:120].replace(sys.executable, "python"), "run"), \
            log.open("wb") as record:
        process = subprocess.Popen(args, env=private_env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        for line in process.stdout:
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
            record.write(line)
        code = process.wait()
    print(f"full log: {log.relative_to(ROOT)}", flush=True)
    return code


def check_file_limits():
    index = subprocess.check_output(["git", "ls-files", "--stage", "-z"], cwd=ROOT)
    problems = []
    for name in tracked_files(index):
        # Dependency lockfiles are generated data; their size follows the resolved graph, not source complexity.
        if name == "Cargo.lock":
            continue
        path = ROOT / name
        if not path.is_file() or path.is_symlink():
            continue  # Skip deleted files and temporary links created by tests.
        try:
            lines = path.read_text(encoding="utf-8").splitlines()
        except UnicodeDecodeError:
            continue
        limit = MAX_FILE_LINES
        if len(lines) > limit:
            problems.append(f"{path.relative_to(ROOT)}: {len(lines)} lines (limit {limit})")
        for number, line in enumerate(lines, 1):
            if len(line) > MAX_LINE_LENGTH:
                problems.append(f"{path.relative_to(ROOT)}:{number}: {len(line)} characters (limit {MAX_LINE_LENGTH})")
    if problems:
        for problem in problems[:20]:
            typer.echo(problem, err=True)
        if len(problems) > 20:
            typer.echo(f"... and {len(problems) - 20} more", err=True)
        raise typer.Exit(1)


def run_checks(match=None, jobs=None):
    native_build.build_targets("worminal-rust", "worminald", "build/gui-peer.so")
    code = run_native_checks()
    if code:
        return code
    from tools.test_runner import run_python
    code = run_python(jobs=jobs, match=match)
    if code or match:
        return code
    return run([sys.executable, "tests/rust_app.py"]) or run([sys.executable, "tests/rust_browser.py"])


RUST_FILE_LINES = 1000


def run_rust_lint():
    if run(["cargo", "fmt", "--all", "--", "--check"]):
        print("Run `cargo fmt --all` to apply rustfmt (100-column lines).")
        return 1
    tracked = subprocess.check_output(["git", "ls-files", "-z", "*.rs"], cwd=ROOT).split(b"\0")
    long = [(path.decode(), lines) for path in tracked if path and (ROOT / path.decode()).is_file()
            and (lines := (ROOT / path.decode()).read_bytes().count(b"\n")) > RUST_FILE_LINES]
    for path, lines in long:
        print(f"{path}: {lines} lines; split files above {RUST_FILE_LINES} lines by responsibility.")
    if long:
        return 1
    # engine-sys links the C engine archive, so it must exist before Rust code is checked.
    native_build.Builder().target("build/libworminal_engine.a")
    return run(["cargo", "clippy", "--locked", "--quiet", "--workspace", "--all-targets",
                "--all-features", "--", "-D", "warnings"])


@checks.command("rust-lint")
def check_rust_lint():
    """Check rustfmt formatting, Rust file length and Clippy (warnings fail) for every crate, test and build script."""
    raise typer.Exit(run_rust_lint())


def run_native_checks():
    from tools.engine_checks import check
    code = check()
    return (code or run_rust_lint() or run_rust_workspace_checks() or run_rust_process_checks()
            or run_rust_frontend_tests() or run_perf_check())


def run_headless_checks():
    native_build.build_targets("worminald")
    code = run_native_checks()
    if code:
        return code
    patterns = ("test_build.py", "test_perf_metrics.py", "test_perf_check.py", "test_cli.py", "test_workspace.py",
                "test_preview_workspace.py", "test_agent_api.py", "test_remote_install.py", "test_remote_upgrade.py", "test_theme.py", "test_config_sync.py", "test_running.py", "test_update_flow.py",
                "test_handoff.py", "test_restore.py", "test_upgrade.py", "test_file_stalls.py", "test_file_tree.py", TERMINAL_VIEW_TEST)
    for pattern in patterns:
        code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                    "-p", pattern, "-q"])
        if code:
            return code
    return 0


PORTABLE = typer.Option(False, help="Link the daemon statically against musl, as releases need; otherwise it links "
                        "this host's glibc (also WORMINAL_PORTABLE=1).")


def choose_daemon_linkage(portable):
    if portable:
        os.environ["WORMINAL_PORTABLE"] = "1"


@builds.callback(invoke_without_command=True)
def build(ctx: typer.Context, portable: bool = PORTABLE,
          heap_profile: bool = typer.Option(False, "--heap-profile", help="Sample live daemon heaps with jemalloc.")):
    """Build the project or a selected target."""
    choose_daemon_linkage(portable)
    if heap_profile:
        os.environ["WORMINAL_HEAP_PROFILE"] = "1"
    if ctx.invoked_subcommand:
        return
    native_build.build_targets()


def release(notes: Path = typer.Option(None, exists=True, dir_okay=False,
                                       help="Markdown release notes; GitHub generates them when omitted.")):
    """Publish a portable GitHub release."""
    from tools import release as releases
    choose_daemon_linkage(True)
    releases.publish(notes)


@builds.command("site")
def build_site(refresh_card: bool = typer.Option(False, help="Regenerate the sharing image; requires Pillow.")):
    """Build the public static website under build/site, without native application dependencies."""
    from tools import site
    if refresh_card:
        site.render_social_card()
    site.build()


@checks.command("site")
def check_site(browser: bool = typer.Option(False, help="Also capture desktop/mobile in private headless Chromium.")):
    """Check site links, metadata, structured data and deployment paths; no native build needed."""
    code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", "test_site.py", "-v"])
    if not code and browser:
        code = run([sys.executable, "tests/site_preview.py"])
    raise typer.Exit(code)


@checks.command("engine")
def check_engine():
    """Check sanitized engine boundaries and the Rust owning wrapper."""
    from tools.engine_checks import check
    raise typer.Exit(check())


def run_rust_workspace_checks():
    return run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-protocol", "-p", "worminal-workspace",
                "-p", "worminal-config", "-p", "worminal-launcher"])


@checks.command("embedded")
def check_embedded(target: str = "riscv32imc-unknown-none-elf"):
    """Exercise the allocator-free master primitives and build them for bare metal."""
    package = ["--locked", "-p", "worminal-protocol", "--no-default-features"]
    raise typer.Exit(run(["cargo", "test", *package, "--lib"])
                     or run(["cargo", "build", *package, "--release", "--target", target]))


@checks.command("workspace")
def check_rust_workspace():
    """Check Rust framing, launch requests, recovery recipes, config sync and local transport."""
    raise typer.Exit(run_rust_workspace_checks())


@measure.command("daemon")
def daemon_perf(label: str = typer.Option(..., help="Filename label for retained measurements."),
                trials: int = typer.Option(5, min=1),
                compare: str = typer.Option(None, help="Git revision with daemon measurements for alternating trials.")):
    """Measure release daemon queue, catalog and frame CPU costs without a display."""
    from tools.daemon_perf import measure
    measure(label, trials, compare)


@measure.command("heap")
def heap_perf():
    """Compare native heap retention and profiling costs across a private terminal lifecycle."""
    from tools.daemon_perf import measure_heap
    measure_heap()


@measure.command("changed-frames")
def changed_frame_perf(label: str = typer.Option(..., help="Filename label for retained measurements."),
                       trials: int = typer.Option(7, min=1),
                       compare: str = typer.Option(None, help="Git baseline for alternating trials.")):
    """Measure extraction and encoding of changed daemon frames."""
    from tools.daemon_perf import measure
    measure(label, trials, compare, changed=True)


def run_perf_check(limits=ROOT / "tools/perf_limits.json"):
    from tools.perf_check import check
    return check(limits)


@checks.command("perf")
def check_perf(limits: Path = typer.Option(ROOT / "tools/perf_limits.json",
                                          help="Reviewed CPU, memory and network limits; never updated by checks.")):
    """Enforce CPU, memory, repaint and network ceilings on release builds."""
    raise typer.Exit(run_perf_check(limits))


@measure.command("network")
def network_perf(label: str = typer.Option(..., help="Filename label for retained measurements."),
                 trials: int = typer.Option(3, min=1),
                 compare: str = typer.Option(None, help="Git baseline for identical service transport workloads.")):
    """Measure sparse traffic and modeled congested frame age; excludes SSH, RTT and presentation."""
    from tools.daemon_perf import measure
    measure(label, trials, compare, network=True)


@checks.command("process")
def check_rust_process():
    """Check headless Rust PTYs, child identities and real zsh restoration on project-local fixtures."""
    raise typer.Exit(run_rust_process_checks())


def run_rust_process_checks():
    native_build.Builder().target("build/libworminal_engine.a")
    return run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-daemon"])


def build_rust_daemon():
    return native_build.Builder().rust_artifact("worminal-daemon")


def run_rust_frontend_tests():
    # GTK widget tests need a display; never the desktop's, and never silently skipped.
    sys.path.insert(0, str(ROOT / "tests"))
    from x11 import isolated_display
    with isolated_display() as env:
        return run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-frontend", "--lib", "--tests"], env=env)


@checks.command("frontend")
def check_rust_frontend():
    """Check imported Rust viewports, frame publication and frontend state."""
    native_build.Builder().target("build/libworminal_engine.a")
    raise typer.Exit(run_rust_frontend_tests())


@builds.command("app")
def build_rust_app():
    """Build the native Rust terminal/browser application with its lazy frontend and browser modules."""
    native_build.build_targets("worminal-rust")
    typer.echo("Built build/bin/worminal-rust; native terminal/SSH/browser. Installation unchanged.")


@checks.command("test-runtime")
def check_test_runtime(prove: bool = typer.Option(False, help="Also require failure with owner cleanup removed.")):
    """Check private display/service shutdown and copied-runtime cleanup, including exception paths."""
    native_build.build_targets("worminald")
    code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                "-p", "test_runtime.py", "-q"])
    if not code and prove:
        code = run([sys.executable, "tests/test_runtime.py", "--prove"])
    raise typer.Exit(code)


@checks.command("app")
def check_rust_app(module_only: bool = typer.Option(
        False, help="Run only launcher/module and GUI broker checks on private displays."),
        match: str = typer.Option(None, help="Run application tests matching this unittest name pattern.")):
    """Check the actual Rust app: private shell input, clipboard, tabs and surviving-session reattachment."""
    native_build.build_targets("worminal", "worminal-rust", "build/gui-peer.so")
    arguments = (["-m", "unittest", "discover", "-s", "tests", "-p", "rust_module.py", "-q"]
                 if module_only else ["tests/rust_app.py"])
    if match:
        arguments = ["-m", "unittest", "discover", "-s", "tests", "-p", "rust_app.py", "-k", match, "-v"]
    raise typer.Exit(run([sys.executable, *arguments]))


@checks.command("notifications")
def check_notifications():
    """Check OSC 99 delivery and click activation on a private session bus and X11 desktop."""
    native_build.build_targets("worminal-rust", "worminald")
    raise typer.Exit(run([sys.executable, "tests/test_notifications.py", "-q"]))


@checks.command("browser")
def check_rust_browser(match: str = typer.Option(None, help="Run browser tests matching this unittest pattern.")):
    """Check real Rust browser views, lazy loading, owner forwarding and local-document security privately."""
    native_build.build_targets("worminal-rust")
    arguments = ["tests/rust_browser.py"]
    if match:
        arguments.extend(["-k", match])
    raise typer.Exit(run([sys.executable, *arguments]))


@builds.command("daemon")
def build_rust_daemon_command():
    """Build the Rust service artifact without publishing or replacing installed daemons."""
    typer.echo(build_rust_daemon())


@checks.command("agent-api")
def check_agent_api():
    """Check headless agent discovery, screen reads and keystrokes on a private workspace."""
    native_build.Builder().target("build/libworminal_engine.a")
    code = run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-protocol",
                "-p", "worminal-daemon", "-p", "worminal-engine", "--lib"])
    if not code:
        code = run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-workspace", "--test", "devices"])
    if not code:
        # Registry publication shares the recovery writer; these existing boundary checks need no C oracle.
        code = run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-workspace",
                    "--test", "state", "invalid_"])
    if not code:
        code = run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-engine", "--test", "selection"])
    if not code:
        candidate = build_rust_daemon()
        code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                    "-p", "test_agent_api.py", "-q"],
                   env={**os.environ, "WORMINAL_TEST_PREVIEW_DAEMON": str(candidate)})
    raise typer.Exit(code)


def run_remote_checks(pattern, *, workspace_test=None):
    from tools.update_storage import verification_environment
    candidate = build_rust_daemon()
    with verification_environment(ROOT) as env:
        if workspace_test:
            code = run(["cargo", "test", "--locked", "--quiet", "-p", "worminal-workspace",
                        "--test", workspace_test], env=env)
            if code:
                return code
        return run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                    "-p", pattern, "-q"],
                   env={**env, "WORMINAL_TEST_PREVIEW_DAEMON": str(candidate)})


@checks.command("master-history")
def check_master_history():
    """Check passive master listing, durable history and live connection leases on private targets."""
    raise typer.Exit(run_remote_checks("test_master_history.py", workspace_test="masters"))


@checks.command("remote-install")
def check_remote_install():
    """Check remote provisioning, Worp peer negotiation and view ordering over private mock SSH."""
    raise typer.Exit(run_remote_checks("test_remote_install.py"))


@checks.command("remote-upgrade")
def check_remote_upgrade():
    """Check private mock-SSH upgrades, publication rollback and live daemon session preservation."""
    raise typer.Exit(run_remote_checks("test_remote_upgrade.py"))


@checks.command("daemon")
def check_rust_daemon():
    """Check the Rust service with Python clients, ownership, output and recovery fixtures."""
    native_build.build_targets("worminald")
    candidate = build_rust_daemon()
    code = run_rust_process_checks()
    for pattern in (TERMINAL_VIEW_TEST, "test_preview_workspace.py", "test_restore.py", "test_workspace.py"):
        if code:
            break
        code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", pattern, "-q"],
                   env={**os.environ, "WORMINAL_TEST_PREVIEW_DAEMON": str(candidate),
                        "WORMINAL_TEST_WORKSPACE_DAEMON": str(candidate),
                        "WORMINAL_TEST_BRIDGE_VERSION": "2"})
    raise typer.Exit(code)


@checks.command("terminal-view")
def check_terminal_view():
    """Check the terminal-only view through a private pseudo-terminal and daemon."""
    native_build.build_targets("worminald")
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", TERMINAL_VIEW_TEST, "-q"]))


@inspect.command("inventory")
def inventory():
    """Record installed hashes, live owners, windows and PTYs without copies or process changes."""
    from tools.migration import inventory
    inventory()


@inspect.command("heap")
def heap(pid: int = typer.Argument(..., min=1, help="Local profiling daemon or master helper PID.")):
    """Save a live jemalloc profile and report estimated bytes by allocation stack."""
    from tools.heap_profile import report
    try:
        typer.echo(json.dumps(report(pid)))
    except (OSError, RuntimeError) as error:
        typer.echo(str(error), err=True)
        raise typer.Exit(1) from error


@inspect.command("running")
def running(prefix: Path = typer.Option("/usr/local", help="Installation prefix to inspect."),
            seconds: float = typer.Option(0, min=0, help="Also sample CPU and memory for this many seconds.")):
    """Report which live Worminal processes run the installed files."""
    from tools import running as live
    records = live.report(str(prefix))
    if seconds and records:
        sys.path.insert(0, str(ROOT / "tests"))
        from perf_metrics import sample_resources
        samples = sample_resources([record["pid"] for record in records], seconds)
        typer.echo("     PID   CPU%  VIRT MiB   RES MiB   PSS MiB  Threads")
        for pid, sample in samples.items():
            typer.echo(f"{pid:8} {sample['cpu_percent']:6.2f} {sample['virtual_kib']/1024:9.1f} "
                       f"{sample['rss_kib']/1024:9.1f} {sample['pss_kib']/1024:9.1f} {sample['threads']:8}")
        cpu = sum(sample["cpu_percent"] for sample in samples.values())
        pss = sum(sample["pss_kib"] for sample in samples.values())
        typer.echo(f"{len(samples)} sampled processes used {cpu:.2f}% of one CPU and {pss/1024:.1f} MiB PSS.")


@setup.command("media")
def media_fixtures():
    """Regenerate silent browser media fixtures (requires ffmpeg)."""
    raise typer.Exit(run([sys.executable, "tests/media_fixtures.py"]))


@setup.command("wayland")
def setup_wayland():
    """Download/extract a project-local Debian Weston runtime; no system installation."""
    from tools.weston import setup
    setup()


@setup.command("audio")
def setup_audio():
    """Prepare private browser-test audio without installing system packages; headless hosts skip it."""
    from tools.audio import setup
    setup()


@setup.callback(invoke_without_command=True)
def setup_check_runtime(ctx: typer.Context):
    """Prepare private test runtimes."""
    if ctx.invoked_subcommand:
        return
    if native_build.headless():
        return
    from tools.audio import setup as setup_audio
    from tools import weston
    setup_audio()
    try:
        weston.command(os.environ.copy())
    except ValueError:
        weston.setup()
    from tools import muffin
    if not muffin.available():
        muffin.setup()


@checks.command("regressions")
def prove_regressions(match: str = typer.Option(None, help="Only run matching regression proofs.")):
    """Rebuild with fixes removed and check that the tests fail."""
    from tools.regressions import prove
    prove(match)


@checks.callback(invoke_without_command=True)
def check(ctx: typer.Context,
          match: str = typer.Option(None, help="Run matching Python checks; full suite is the default."),
          jobs: int = typer.Option(None, min=1, show_default="available CPUs // 2 + 1",
                                   help="Independent Python workers; --jobs 1 runs serially.")):
    """Run all checks or select a suite."""
    if ctx.invoked_subcommand:
        return
    raise typer.Exit(run_checks(match, jobs))


@checks.command("python")
def check_python(jobs: int = typer.Option(None, min=1, show_default="available CPUs // 2 + 1"),
                 match: str = typer.Option(None),
                 module: list[str] = typer.Option(None, help="Top-level module; repeat to select several."),
                 perf: bool = typer.Option(True, help="Enforce the performance ceilings first.")):
    """Enforce performance ceilings, then run Python checks; use check to build other prerequisites first."""
    from tools.test_runner import run_python
    raise typer.Exit((perf and run_perf_check()) or run_python(jobs=jobs, match=match, modules=module or ()))


@checks.command("keys")
def check_keys():
    """Check keys, mouse input, and clipboard bytes on private Xvfb displays."""
    native_build.build_targets()
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_keys.py", "-q"]))


@checks.command("upgrade")
def check_upgrade():
    """Verify automatic replacements, rollback, legacy bootstrap, and live tab identities privately."""
    native_build.build_targets("worminald")
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_upgrade.py", "-q"]))


@updates.command("device")
def upgrade_device(target: str = typer.Argument(..., help="Existing device's SSH host or user@host."),
                   source_prefix: Path = typer.Option(Path("/usr/local"), help="Current installed source prefix.")):
    """Copy this device's installed Worminal release to an existing compatible device over SSH."""
    from tools.remote_upgrade import upgrade
    try:
        receipt = upgrade(target, source_prefix)
    except (OSError, ValueError, RuntimeError) as error:
        typer.echo(str(error), err=True)
        raise typer.Exit(1) from error
    typer.echo(json.dumps(receipt))
    if not receipt["active"]:
        raise typer.Exit(1)


@updates.command("daemon")
def upgrade_daemon(executable: Path = typer.Option(
        Path("/usr/local/bin/worminald"), exists=True, dir_okay=False, help="Installed release daemon.")):
    """Activate the installed v2 daemon while preserving a pre-automatic daemon's live tabs."""
    from tools.daemon_upgrade import upgrade
    upgrade(executable)


@checks.command("handoff")
def check_handoff():
    """Check native state snapshots and live transfers between current daemons."""
    native_build.build_targets("worminald")
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_handoff.py", "-q"]))


@checks.command("restore")
def check_restore():
    """Check tab/directory recovery across daemon shutdowns and crashes, including real zsh startup."""
    native_build.build_targets("worminald")
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_restore.py", "-q"]))


@checks.command("headless")
def check_headless():
    """Run native and service checks that need no X11 display."""
    raise typer.Exit(run_headless_checks())


@checks.command("bridge")
def check_bridge():
    """Verify input and output stay independent under SSH bridge congestion on v2."""
    native_build.build_targets("worminald")
    for version, daemon in (("2", "worminald"),):
        code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                    "-p", "test_workspace.py", "-k", "bridge_congestion", "-q"],
                   env={**os.environ, "WORMINAL_TEST_WORKSPACE_DAEMON": daemon,
                        "WORMINAL_TEST_BRIDGE_VERSION": version})
        if code:
            raise typer.Exit(code)


def run_display_checks(pattern, *, executable=None, master=None, match=None):
    # copy_runtime uses this isolated launcher; never exercise a stale candidate binary.
    native_build.build_targets("worminal-rust")
    from tools.update_storage import verification_environment
    from tools.test_runner import retire_worker
    with verification_environment(ROOT) as env:
        if executable:
            env["WORMINAL_TEST_EXECUTABLE"] = str(executable.resolve())
        if master:
            env["WORMINAL_TEST_REAL_MASTER"] = master
        arguments = [sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", pattern, "-q"]
        if match:
            arguments.extend(["-k", match])
        process = subprocess.Popen(arguments, env=env)
        try:
            return process.wait()
        finally:
            retire_worker(process, Path(env["WORMINAL_TEST_CHECKS_DIR"]))


@checks.command("window-updates")
def check_window_updates(match: str = typer.Option(None, help="Select private window replacement regressions.")):
    """Check atomic GUI handoff, concurrent window edits, browser rollback and live shell preservation."""
    raise typer.Exit(run_display_checks("test_window_replacement.py", match=match))


@checks.command("master-tabs")
def check_master_tabs():
    """Check master-scoped close/detach commands, shell lifecycle and unrelated-host preservation."""
    raise typer.Exit(run_display_checks("test_master_detach.py"))


@checks.command("master-startup")
def check_master_startup(
    executable: Path = typer.Option(None, help="Executable to check; defaults to project build."),
    master: str = typer.Option(None, help="Use real SSH with a private remote workspace."),
):
    """Check native --master startup and input on private Xvfb, using an isolated workspace."""
    raise typer.Exit(run_display_checks("test_master_startup.py", executable=executable, master=master))


@checks.command("network")
def check_network(daemon: Path = typer.Option(None, help="Compatible v2 daemon binary to check a baseline.")):
    """Check redundant catalogs/rows, stationary scrolling, and complete-frame flushing."""
    if daemon is None:
        native_build.build_targets("worminald")
        daemon = runtime_binary("worminald")
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_preview_workspace.py", "-k", "redundant_catalog",
                         "-k", "frame_transport", "-k", "redraw_rows", "-k", "scroll_at_boundary",
                         "-k", "scrolling_", "-k", "synchronized_redraw", "-k", "input_without_local_echo",
                         "-k", "partially_sent_snapshot", "-k", "row_spans", "-q"],
                        env={**os.environ, "WORMINAL_TEST_PREVIEW_DAEMON": str(daemon.resolve())}))


@checks.command("window-state")
def check_window_state():
    """Check the public session-bus directory interface on a private bus and display."""
    native_build.build_targets()
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_window_state.py", "-v"]))


@checks.command("window-activation")
def check_window_activation():
    """Check new-window focus under Cinnamon's Muffin on a private display."""
    native_build.build_targets()
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_window_activation.py", "-v"]))


@setup.command("window-activation")
def setup_window_activation():
    """Prepare a project-local Muffin runtime for private activation checks, without system installation."""
    from tools.muffin import setup
    setup()


@checks.command("lint")
def lint():
    """Check file limits and run Clang static analysis (requires clang-tidy)."""
    check_file_limits()
    native_build.analyze()


def clean():
    """Remove generated binaries and headers."""
    native_build.clean()


@checks.command("build")
def check_build():
    """Check build freshness, installation, runtime configuration and cleanup."""
    for pattern in ("test_build.py", "test_theme.py", "test_auto_update.py"):
        code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", pattern, "-q"])
        if code:
            raise typer.Exit(code)


@checks.command("install")
def check_install(installed: bool = typer.Option(False, help='Verify published /usr/local artifacts without writing.'),
                  skip_build: bool = typer.Option(False, help='Verify existing artifacts, including transferred builds.')):
    """Stage /usr/local privately; verify hashes, native SSH input, browser and loaded module paths."""
    if not skip_build:
        native_build.build_targets()
    raise typer.Exit(run([sys.executable, "tests/installation.py", *(['--installed'] if installed else [])]))


@checks.command("browser-target")
def check_browser_target():
    """Check browser target detection, path encoding and terminal conversion privately."""
    check_file_limits()
    native_build.build_targets("worminal", "worminald")
    raise typer.Exit(run([sys.executable, "-m", "unittest", "discover", "-s", "tests",
                         "-p", "test_preview_workspace.py", "-k", "browser_command", "-q"]))


def install(prefix: Path = typer.Option(None, help="Installation prefix (default: PREFIX or ~/.local)."),
            skip_build: bool = typer.Option(False, help="Publish an existing user build without rebuilding."),
            portable: bool = PORTABLE):
    """Build and install the project."""
    choose_daemon_linkage(portable)
    native_build.install(prefix, skip_build=skip_build)


class TimerAction(str, Enum):
    """Typer 0.7 (root's distro package, used under sudo) lacks click_type, so choices are an Enum."""
    install = "install"
    remove = "remove"


@updates.command("auto")
def auto_update(timer: TimerAction = typer.Option(
        None, help="Manage the daily 03:00 systemd user timer instead of updating.")):
    """Update /usr/local from the tip of main if it changed and passes build and check."""
    from tools import auto_update as updates
    raise typer.Exit(updates.update() if timer is None else updates.schedule(timer is TimerAction.remove) or 0)


@updates.callback(invoke_without_command=True)
def update_checkout(ctx: typer.Context,
                    prefix: str = typer.Option("/usr/local", help="Installation prefix."),
                    check: bool = typer.Option(False, help="Also run the full suite before installing.")):
    """Install and verify this checkout or update a device."""
    if ctx.invoked_subcommand:
        return
    from tools.auto_update import publish
    raise typer.Exit(publish(prefix=prefix, checked=check))


def uninstall(prefix: Path = typer.Option(None, help="Prefix used for installation.")):
    """Remove installed files."""
    native_build.uninstall(prefix)




@measure.command("latency")
def latency_visible(trials: int = typer.Option(10, min=1), keys: int = typer.Option(50, min=1),
                    trace_startup: bool = typer.Option(False, help="Include diagnostic startup milestones."),
                    shell: bool = typer.Option(False, help="Include interactive shell initialization."),
                    startup_resources: bool = typer.Option(False, help="Sample first-ready CPU and peak RSS counters."),
                    saved_tabs: int = typer.Option(0, min=0, help="Seed service-owned tabs before measurement."),
                    varied_labels: bool = typer.Option(False, help="Seed tabs in distinct project-local directories."),
                    bridge_delay_ms: int = typer.Option(None, min=0, help="Use a private delayed SSH bridge fixture."),
                    master: str = typer.Option(None, help="Measure real SSH using an isolated remote workspace."),
                    remote_echo: str = typer.Option(None, help="Path to build/latency_echo on the remote host."),
                    input_method: str = typer.Option("none", help="none, or ibus: a private ibus-daemon, as on "
                                                                     "desktops with GTK_IM_MODULE=ibus."),
                    snapshot: Path = typer.Option(None, help="Save current binaries/modules as a comparison baseline."),
                    compare: Path = typer.Option(None, help="Alternate trials with a saved baseline directory.")):
    """Measure real key events to visible echo and fresh/additional window presentation."""
    native_build.build_targets("worminal", "worminald", "build/latency_echo")
    options = ["--input-method", input_method] + (["--snapshot", str(snapshot)] if snapshot else []) + (["--compare", str(compare)] if compare else [])
    if varied_labels:
        options += ["--varied-labels"]
    if startup_resources:
        options += ["--startup-resources"]
    if shell:
        options += ["--shell"]
    if trace_startup:
        options += ["--trace-startup"]
    if bridge_delay_ms is not None:
        options += ["--bridge-delay-ms", str(bridge_delay_ms)]
    if master:
        options += ["--real-master", master, "--remote-echo", remote_echo or ""]
    raise typer.Exit(run([sys.executable, "tests/visible_latency.py", "--trials", str(trials),
                          "--keys", str(keys), "--saved-tabs", str(saved_tabs), *options]))


@measure.command("startup")
def profile_startup(shell: bool = typer.Option(False, help="Include interactive shell initialization.")):
    """Trace private-display startup syscalls; diagnostic timings include tracing overhead."""
    native_build.build_targets("worminal", "worminald", "build/latency_echo")
    raise typer.Exit(run([sys.executable, "tests/startup_profile.py", *(["--shell"] if shell else [])]))


@measure.command("browser")
def browser_perf(trials: int = typer.Option(5, min=1),
                 snapshot: Path = typer.Option(None), compare: Path = typer.Option(None),
                 cold_open: bool = typer.Option(False, help="Measure fresh process launch directly into a browser."),
                 established_profile: bool = typer.Option(
                     False, help="Initialize profile storage before measured launches."),
                 trace_startup: bool = typer.Option(False, help="Log startup milestones; timings include log I/O."),
                 profile_cpu: bool = typer.Option(
                     False, help="Diagnostically sample startup CPU without perf privileges."),
                 kind: str = typer.Option("all", help="Target: all, http or file.")):
    """Measure browser presentation, including direct cold launches, on private Xvfb."""
    native_build.build_targets("worminal", "worminald", "build/latency_echo")
    options = (["--snapshot", str(snapshot)] if snapshot else []) + (["--compare", str(compare)] if compare else [])
    options += ["--kind", kind, *(["--cold-open"] if cold_open else [])]
    if trace_startup:
        options += ["--trace-startup"]
    if established_profile:
        options += ["--established-profile"]
    if profile_cpu:
        native_build.build_targets("build/browser_cpu.so")
        options += ["--profile-cpu"]
    raise typer.Exit(run([sys.executable, "tests/browser_perf.py", "--trials", str(trials), *options]))


@measure.command("catalog")
def catalog_perf(trials: int = typer.Option(3, min=1),
                 pty_only: bool = typer.Option(False, "--pty-only", help="Trigger PTY output without keyboard events.")):
    """Measure GUI redraws, CPU and memory during ignored title requests on private Xvfb."""
    options = ["--pty-only"] if pty_only else []
    print(json.dumps(measure_gui("catalog", trials, *options), indent=2))


@measure.command("idle")
def idle_perf(tabs: int = typer.Option(IDLE_TABS, min=1), seconds: int = typer.Option(IDLE_SECONDS, min=1),
              trials: int = typer.Option(3, min=1)):
    """Measure quiet GUI and daemon CPU, paints and memory with retained terminal tabs."""
    print(json.dumps(measure_gui("idle", trials, str(tabs), str(seconds)), indent=2))


@measure.command("memory")
def memory_breakdown(tabs: int = typer.Option(IDLE_TABS, min=1)):
    """Compare quiet tabs, GTK and direct X11 text rendering on private Xvfb."""
    native_build.build_targets("worminal", "worminald", "build/latency_echo", "build/gtk_memory", "build/x11_memory")
    raise typer.Exit(run([sys.executable, "tests/memory_breakdown.py", str(tabs)]))


@measure.command("resize")
def resize_memory(cycles: int = typer.Option(10, min=1),
                  history: int = typer.Option(10000, min=0, max=100000)):
    """Track frontend and workspace memory over repeated private window resizes."""
    native_build.build_targets("worminal", "worminald", "build/latency_echo")
    raise typer.Exit(run([sys.executable, "tests/resize_memory.py", str(cycles), str(history)]))


@measure.command("interaction")
def interaction_perf(trials: int = typer.Option(10, min=1), samples: int = typer.Option(20, min=1),
                     tabs: int = typer.Option(2, min=2, help="Retained tabs in each private workspace."),
                     pace_ms: float = typer.Option(0, min=0, help="Idle time before each measured interaction."),
                     compare: Path = typer.Option(None, help="Saved latency baseline directory.")):
    """Measure tab ownership, cached switching, and wheel/page scrolling to visible pixels."""
    native_build.build_targets("worminal", "worminald", "build/latency_echo")
    options = ["--compare", str(compare)] if compare else []
    raise typer.Exit(run([sys.executable, "tests/interaction_perf.py", "--trials", str(trials),
                          "--samples", str(samples), "--pace-ms", str(pace_ms), "--tabs", str(tabs), *options]))


@measure.command("frame")
def frame_perf(compare: Path = typer.Option(None, help="Saved latency baseline directory."),
               startup: bool = typer.Option(False, help="Measure new-tab output while another tab is writing.")):
    """Measure paced PTY output to complete frames without keyboard-response boosting."""
    native_build.build_targets("worminald")
    variants = [("candidate", runtime_binary("worminald"))]
    if compare:
        daemon = runtime_binary("worminald", prefix=compare.resolve())
        if not daemon.is_file():
            raise typer.BadParameter("Comparison directory must contain worminald")
        variants.insert(0, ("baseline", daemon))
    for label, daemon in variants:
        code = run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p",
                    "test_preview_workspace.py", "-k", "new_tab_output" if startup else "paced_output", "-q"],
                   env={**os.environ, "WORMINAL_TEST_PREVIEW_DAEMON": str(daemon),
                        "WORMINAL_FRAME_PERF_NAME": label})
        if code:
            raise typer.Exit(code)




@measure.command("master")
def master_perf(host: str):
    """Compare ordinary SSH with v2 input/frame latency, scrolling, and tab-switch traffic."""
    raise typer.Exit(run([sys.executable, "tests/master_perf.py", host]))


@measure.command("master-traffic")
def master_traffic(host: str):
    """Measure SSH -C wire KiB/s of hidden busy tabs on HOST's installed daemon, isolated scope (~30 s)."""
    raise typer.Exit(run([sys.executable, "tests/master_traffic.py", host]))


@measure.command("codex")
def codex_perf(host: str, visible: bool = typer.Option(False, help="Observe real GTK pixels on private Xvfb.")):
    """Compare unsubmitted typing in real Codex through ordinary SSH and --master."""
    native_build.build_targets("worminald")
    raise typer.Exit(run([sys.executable, "tests/codex_visible_perf.py" if visible else "tests/codex_perf.py", host]))


@checks.command("window-movement")
def movement():
    """Check offscreen Alt-dragging under private Muffin."""
    native_build.build_targets()
    raise typer.Exit(run([sys.executable, "tests/proof_window_move.py"]))


@measure.command("timings")
def timings(run: str = typer.Argument(None, help="Run file name or unique part of it; default is the latest."),
            depth: int = typer.Option(4, min=1, help="Levels of the span tree to show."),
            minimum: float = typer.Option(0.5, help="Hide spans faster than this many seconds."),
            list_runs: bool = typer.Option(False, "--list", help="List recorded runs instead."),
            compare: bool = typer.Option(False, "--compare", help="Compare with the previous run of the same command.")):
    """Show where the time of a recorded manage.py run went (every command records its own)."""
    runs = timing.runs()
    if list_runs:
        for path in runs[-30:]:
            spans, roots = timing.load(path)
            typer.echo(f"{path.name}  {max((root['seconds'] for root in roots), default=0):8.1f}s")
        return
    chosen = [path for path in runs if not run or run in path.name]
    if not chosen:
        raise typer.Exit("No recorded runs; run a manage.py command first.")
    latest = chosen[-1]
    typer.echo(timing.render(latest, depth=depth, minimum=minimum))
    if compare:
        command = latest.name.split("-", 2)[2]
        earlier = [path for path in chosen[:-1] if path.name.endswith("-" + command)]
        typer.echo("\n" + (timing.compare(latest, earlier[-1]) if earlier else "No earlier run of this command."))
