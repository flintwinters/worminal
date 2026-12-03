"""Copy a complete native Rust application into a project-owned fixture directory."""
from pathlib import Path
import shutil
import sys
import subprocess
import time

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
from tools.build import RUST_BROWSER_MODULE, RUST_FRONTEND_MODULE, RUST_FRONTEND_SYMBOL
from tools.paths import runtime_binary, module_path, CHECKS


def preloadable_daemon():
    """A dynamically linked daemon build: LD_PRELOAD fault injection cannot enter the static release worminald."""
    from tools.build import Builder
    return Builder().rust_artifact("worminal-daemon")


def size_window(env, wid, width, height, *, held=1.0, timeout=8):
    """Resize a Rust window and keep it at that size. Once mapped, the app fits its window to the configured
    grid on the terminal's first allocation, which can land after an early resize and silently undo it; the
    fit happens once, so a size that holds afterwards stays."""
    target = {'WIDTH': str(width), 'HEIGHT': str(height)}
    deadline = time.monotonic() + timeout
    held_since = None
    while held_since is None or time.monotonic() - held_since < held:
        geometry = dict(line.split('=', 1) for line in subprocess.run(
            ['xdotool', 'getwindowgeometry', '--shell', wid], env=env, check=True, capture_output=True,
            text=True).stdout.split())
        if all(geometry.get(key) == value for key, value in target.items()):
            held_since = held_since or time.monotonic()
        else:
            if time.monotonic() > deadline:
                raise AssertionError(f'window {wid} kept {geometry} instead of {width}x{height}')
            held_since = None
            subprocess.run(['xdotool', 'windowsize', wid, str(width), str(height)], env=env, check=True)
        time.sleep(.05)


def copy_runtime(directory, *, browser=False):
    base = Path(directory)
    (base / 'bin').mkdir(exist_ok=True)
    (base / 'lib/worminal').mkdir(parents=True, exist_ok=True)
    for name in ('worminal-rust', 'worminald'):
        shutil.copy2(runtime_binary(name), runtime_binary(name, prefix=base))
    modules = [RUST_FRONTEND_MODULE, *([RUST_BROWSER_MODULE] if browser else [])]
    for name in modules:
        shutil.copy2(module_path(name), module_path(name, prefix=base))
    return runtime_binary('worminal-rust', prefix=base)


def window(env, process):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise AssertionError(f"Rust app exited: {process.stderr.read().decode(errors='replace')}")
        result = subprocess.run(['xdotool', 'search', '--onlyvisible', '--pid', str(process.pid)],
                                env=env, capture_output=True, text=True, timeout=2)
        if result.returncode == 0:
            return result.stdout.splitlines()[0]
        time.sleep(.02)
    raise AssertionError('Rust window did not open')



def stop_application(process):
    if process.poll() is None: process.terminate()
    _, error = process.communicate(timeout=5)
    if error:
        with (CHECKS / "rust-app-ui.log").open('ab') as log: log.write(error)
