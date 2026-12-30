"""Run X11 checks on a display that cannot reach the desktop session."""

from contextlib import ExitStack, contextmanager
import os
import select
import shutil
import signal
import subprocess
import time
import tempfile
from pathlib import Path

from runtime import CHECKS
import uuid

from workspace_protocol import master_scope, stop_workspace


def long_file_list(directory):
    for index in range(80):
        (directory / f'file-{index:02}').touch()


def sidebar_rows(server, wid):
    from Xlib import X
    from visible_latency import image_bytes
    view = server.create_resource_object('window', int(wid))
    return image_bytes(view.get_image(5, 65, 110, 160, X.ZPixmap, 0xffffffff))


def selection(window):
    from Xlib import X, error
    try:
        value = window.get_full_property(window.display.get_atom("_WORMINAL_TEST_SELECTION"), X.AnyPropertyType)
        if value:
            if window.get_wm_name() != "worminal":
                raise AssertionError("Worminal window title changed")
            text = value.value if isinstance(value.value, str) else value.value.decode()
            cursor, title = text.split(" ", 1)
            return int(cursor), title
    except error.BadWindow:
        pass
    return None, None


def selected_tab(env, window):
    from Xlib import display
    connection = display.Display(env["DISPLAY"])
    try:
        return selection(connection.create_resource_object("window", int(window)))
    finally:
        connection.close()


def tab_title(env, window):
    return selected_tab(env, window)[1]


def windows_for_tab(env, title):
    found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^worminal$"],
                           env=env, capture_output=True, text=True)
    return [wid for wid in found.stdout.splitlines() if tab_title(env, wid) == title]


def close_window(env, title=None, wm_class=None, window=None):
    """Close one shared-owner window without XKillClient terminating its peers."""
    from Xlib import X, display, protocol

    if window is None:
        window = (normal_windows(env, wm_class) if wm_class else windows_for_tab(env, title))[0]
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
        env["WORMINAL_TEST_SELECTION"] = "1"
        env["WORMINAL_SHARED_SOCKET_SCOPE"] = f"test-{os.getpid()}-{uuid.uuid4().hex}"
        workspace_env = env
        env.pop("XAUTHORITY", None)
        # A private display must not reach the desktop's input method: GTK would route every test key through
        # the user's ibus-daemon, making results depend on that session. input_method() opts in privately.
        for variable in ("IBUS_ADDRESS", "XMODIFIERS", "QT_IM_MODULE", "QT_IM_MODULES", "CLUTTER_IM_MODULE"):
            env.pop(variable, None)
        env["GTK_IM_MODULE"] = "gtk-im-context-simple"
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


def private_session(env, name):
    """Environment for a desktop service run under `dbus-run-session`: a private session bus and private
    configuration directories keep the user's desktop settings and services out of reach."""
    home = CHECKS / name
    environment = {key: value for key, value in env.items()
                   if key not in ("DBUS_SESSION_BUS_ADDRESS", "IBUS_ADDRESS")}
    for variable in ("XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"):
        environment[variable] = str(home / variable.lower())
        Path(environment[variable]).mkdir(parents=True, mode=0o700, exist_ok=True)
    return environment


@contextmanager
def session_service(command, environment, log):
    """Run `command` under its own `dbus-run-session` in a new process group and stop the whole group.

    Terminating dbus-run-session alone orphans its bus daemon and every service that bus activated (gvfsd
    mounts FUSE in the private runtime directory), so teardown signals the group and waits for it to empty."""
    service = subprocess.Popen(["dbus-run-session", "--", *command], env=environment, stdout=log, stderr=log,
                               start_new_session=True)
    try:
        yield service
    finally:
        for sig in (signal.SIGTERM, signal.SIGKILL):
            if group_stopped(service, sig):
                break
        service.wait(timeout=5)


def group_stopped(leader, sig, grace=5):
    """Send `sig` to `leader`'s process group; whether the group empties within `grace` seconds."""
    deadline = time.monotonic() + grace
    try:
        os.killpg(leader.pid, sig)
        while time.monotonic() < deadline:
            leader.poll()  # reap the leader so the group can empty
            os.killpg(leader.pid, 0)
            time.sleep(.05)
    except ProcessLookupError:
        return True
    return False


@contextmanager
def input_method(env):
    """Route GTK keys in `env` through a private ibus-daemon, as desktops with GTK_IM_MODULE=ibus do.

    Settings stay in memory; the daemon's bus address is passed explicitly, so neither side can find the
    user's ibus-daemon. The ibus GTK module still sends every key there, which is what this measures."""
    if not (shutil.which("ibus-daemon") and shutil.which("dbus-run-session")):
        raise RuntimeError("Install ibus and dbus to measure the input-method path")
    environment = private_session(env, "ibus")
    environment["GSETTINGS_BACKEND"] = "memory"
    environment["GIO_USE_VFS"] = "local"
    addresses = Path(environment["XDG_CONFIG_HOME"]) / "ibus/bus"
    shutil.rmtree(addresses, ignore_errors=True)
    with (CHECKS / "ibus.log").open("ab") as log, session_service(
            ["ibus-daemon", "--panel=disable", "--emoji-extension=disable", "--cache=none"],
            environment, log) as daemon:
        deadline = time.monotonic() + 10
        address = None
        while address is None:
            for path in addresses.glob("*"):
                lines = path.read_text().splitlines()
                address = next((line.split("=", 1)[1] for line in lines if line.startswith("IBUS_ADDRESS=")), None)
            if address is None:
                if time.monotonic() > deadline or daemon.poll() is not None:
                    raise RuntimeError("The private ibus-daemon published no address")
                time.sleep(.05)
        env.update(GTK_IM_MODULE="ibus", IBUS_ADDRESS=address)
        # The plain keyboard-layout engine most desktops select: it composes nothing, but still answers every key.
        subprocess.run(["ibus", "engine", "xkb:us::eng"], env={**environment, "IBUS_ADDRESS": address},
                       check=True, timeout=10, stdout=log, stderr=log)
        yield daemon


@contextmanager
def window_manager(env, desktops=3):
    """Run xfwm4 on a private display with `desktops` virtual desktops; None when it is not installed."""
    if not (shutil.which("xfwm4") and shutil.which("dbus-run-session")):
        yield None
        return
    # xfwm4 reads its settings through xfconf, which would persist them.
    environment = private_session(env, "xfwm4")
    with (CHECKS / "xfwm4.log").open("ab") as log, session_service(
            ["xfwm4", "--compositor=off", "--sm-client-disable"], environment, log) as manager:
        deadline = time.monotonic() + 10
        while subprocess.run(["xdotool", "set_num_desktops", str(desktops)], env=env,
                             stderr=subprocess.DEVNULL).returncode != 0 or subprocess.run(
                ["xdotool", "get_num_desktops"], env=env, capture_output=True, text=True).stdout.strip() != str(desktops):
            if time.monotonic() > deadline or manager.poll() is not None:
                raise RuntimeError("xfwm4 did not manage the private display")
            time.sleep(.05)
        yield manager
