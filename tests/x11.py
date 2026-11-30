"""Run X11 checks on a display that cannot reach the desktop session."""

from contextlib import ExitStack, contextmanager
import os
import select
import shutil
import subprocess
import time
import tempfile
from pathlib import Path

from runtime import CHECKS
import uuid

from workspace_protocol import master_scope, stop_workspace


def close_window(env, title=None, timeout=5, wm_class=None):
    """Close one shared-owner window, by exact title or class, without XKillClient terminating its peers."""
    from Xlib import X, display, protocol

    search = ["--class", wm_class] if wm_class else ["--name", f"^{title}$"]
    window = subprocess.check_output(
        ["xdotool", "search", "--onlyvisible", *search],
        env=env, text=True, timeout=timeout).splitlines()[0]
    connection = display.Display(env["DISPLAY"])
    try:
        client = connection.create_resource_object("window", int(window))
        client.send_event(protocol.event.ClientMessage(window=client,
            client_type=connection.intern_atom("WM_PROTOCOLS"),
            data=(32, [connection.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0])))
        connection.sync()
    finally:
        connection.close()


def normal_windows(env, wm_class):
    """Return application toplevels, excluding WebKit/GTK tooltips and override-redirect popups."""
    from Xlib import X, display, error
    found = subprocess.run(['xdotool', 'search', '--onlyvisible', '--class', wm_class],
                           env=env, capture_output=True, text=True)
    if found.returncode:
        return []
    connection = display.Display(env['DISPLAY'])
    try:
        window_type = connection.intern_atom('_NET_WM_WINDOW_TYPE')
        normal = connection.intern_atom('_NET_WM_WINDOW_TYPE_NORMAL')
        windows = []
        for identity in found.stdout.splitlines():
            try:
                window = connection.create_resource_object('window', int(identity))
                if window.get_attributes().override_redirect:
                    continue
                types = window.get_full_property(window_type, X.AnyPropertyType)
                if types is None or normal in types.value:
                    windows.append(identity)
            except error.BadWindow:
                continue  # A committed handoff can retire an enumerated XID before inspection.
        return windows
    finally:
        connection.close()


@contextmanager
def isolated_display():
    for tool in ("Xvfb", "xdotool"):
        if not shutil.which(tool):
            raise RuntimeError(f"Install {tool} to run the X11 checks")

    read_fd, write_fd = os.pipe()
    server = None
    workspace_env = None
    CHECKS.mkdir(parents=True, exist_ok=True)
    errors = tempfile.NamedTemporaryFile(prefix="xvfb-", suffix=".log", dir=CHECKS, delete=False)
    try:
        server = subprocess.Popen(
            ["Xvfb", "-displayfd", str(write_fd), "-screen", "0", "1024x768x24", "-nolisten", "tcp"],
            pass_fds=(write_fd,),
            stdout=subprocess.DEVNULL,
            stderr=errors,
        )
        os.close(write_fd)
        write_fd = -1
        ready, _, _ = select.select([read_fd], [], [], 5)
        number = os.read(read_fd, 32).strip() if ready else b""
        if not number.isdigit():
            detail = server.poll()
            server.terminate()
            server.communicate(timeout=5)
            stderr = Path(errors.name).read_bytes()
            raise RuntimeError(
                f"Xvfb did not start a private display (exit status: {detail}): "
                f"{stderr.decode(errors='replace')[-500:]}")

        env = os.environ.copy()
        env["DISPLAY"] = f":{number.decode()}"
        env["WORMINAL_SHARED_SOCKET_SCOPE"] = f"test-{os.getpid()}-{uuid.uuid4().hex}"
        workspace_env = env
        env.pop("XAUTHORITY", None)
        # -displayfd reports the chosen display before Xvfb accepts clients.
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if subprocess.run(["xdotool", "getdisplaygeometry"], env=env,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
                break
            time.sleep(0.01)
        else:
            raise RuntimeError("Private Xvfb display never accepted connections")
        yield env
    finally:
        try:
            # Services outlive windows and may execute a copied runtime. Wait for their exit before
            # fixture deletion: NFS retains mapped/unlinked executables as .nfs files until then.
            with ExitStack() as cleanup:
                if workspace_env is not None:
                    # A fixture's fake SSH master runs its own private daemon.
                    master_env = {**workspace_env, "WORMINAL_SHARED_SOCKET_SCOPE":
                                  master_scope(workspace_env["WORMINAL_SHARED_SOCKET_SCOPE"])}
                    for version in (1, 2):
                        cleanup.callback(stop_workspace, workspace_env, version=version)
                        cleanup.callback(stop_workspace, master_env, version=version)
        finally:
            os.close(read_fd)
            if write_fd != -1:
                os.close(write_fd)
            if server is not None:
                server.terminate()
                try:
                    server.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.communicate()
            errors.close()


def window_for_pid(root, atom, pid, *, mapped=False):
    """The first descendant of `root` whose `_NET_WM_PID` (`atom`) is `pid`."""
    from Xlib import X

    for window in root.query_tree().children:
        value = window.get_full_property(atom, X.AnyPropertyType)
        if (value and len(value.value) == 1 and value.value[0] == pid and
                (not mapped or window.get_attributes().map_state == X.IsViewable)):
            return window
        found = window_for_pid(window, atom, pid, mapped=mapped)
        if found:
            return found
    return None


def keypress(connection, *symbols):
    """Press a chord of keysyms through XTEST and release it in reverse."""
    from Xlib import X
    from Xlib.ext import xtest

    for symbol in symbols:
        xtest.fake_input(connection, X.KeyPress, connection.keysym_to_keycode(symbol))
    for symbol in reversed(symbols):
        xtest.fake_input(connection, X.KeyRelease, connection.keysym_to_keycode(symbol))
    connection.sync()


@contextmanager
def window_manager(env, desktops=3):
    """Run xfwm4 on a private display with `desktops` virtual desktops; None when it is not installed."""
    if not (shutil.which("xfwm4") and shutil.which("dbus-run-session")):
        yield None
        return
    # xfwm4 reads its settings through xfconf, which would persist them: a private session bus and private
    # configuration directories keep the user's desktop settings out of reach.
    home = CHECKS / "xfwm4"
    environment = {key: value for key, value in env.items() if key != "DBUS_SESSION_BUS_ADDRESS"}
    environment.update({name: str(home / name.lower()) for name in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME",
                                                                     "XDG_DATA_HOME", "XDG_RUNTIME_DIR")})
    for name in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"):
        Path(environment[name]).mkdir(parents=True, mode=0o700, exist_ok=True)
    with (CHECKS / "xfwm4.log").open("ab") as log:
        manager = subprocess.Popen(["dbus-run-session", "--", "xfwm4", "--compositor=off", "--sm-client-disable"],
                                   env=environment, stdout=log, stderr=log)
    try:
        deadline = time.monotonic() + 10
        while subprocess.run(["xdotool", "set_num_desktops", str(desktops)], env=env,
                             stderr=subprocess.DEVNULL).returncode != 0 or subprocess.run(
                ["xdotool", "get_num_desktops"], env=env, capture_output=True, text=True).stdout.strip() != str(desktops):
            if time.monotonic() > deadline or manager.poll() is not None:
                raise RuntimeError("xfwm4 did not manage the private display")
            time.sleep(.05)
        yield manager
    finally:
        manager.terminate()
        manager.wait(timeout=5)
