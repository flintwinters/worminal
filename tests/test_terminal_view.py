"""Drive the terminal-only frontend and a real daemon with a private PTY."""
from runtime import CHECKS, ROOT, runtime_binary
from workspace_protocol import master_scope

import fcntl
import os
from pathlib import Path
import select
import shlex
import socket
import struct
import subprocess
import tempfile
import termios
import time
import unittest
import uuid


DAEMON = runtime_binary(os.environ.get("WORMINAL_TEST_WORKSPACE_DAEMON", "worminald"))

ACTIVE_TAB = b"\x1b[0;1;38;2;24;24;24;48;2;216;216;216m"
IDLE_TAB = b"\x1b[0;38;2;216;216;216;48;2;24;24;24m"
RESET = b"\x1b[0m"
# Kitty keyboard spellings of the graphical window's hotkeys, which the view shares.
CTRL_SHIFT_T = b"\x1b[116;6u"
CTRL_SHIFT_Q = b"\x1b[113;6u"
CTRL_TAB = b"\x1b[9;5u"
CTRL_SHIFT_TAB = b"\x1b[9;6u"


def tab_text(label, column=1, row=1, star=None):
    prefix = 3 if star else 1
    foreground = f"\x1b[{row};{column + prefix}H".encode() + label
    if star:
        foreground = f"\x1b[{row};{column + 1}H{star}".encode() + foreground
    return b" " * (prefix + len(label) + 1) + foreground


def controlling_tty():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def stop(process):
    if process.poll() is None:
        process.terminate()
    process.communicate(timeout=5)


class TerminalViewTest(unittest.TestCase):
    def setUp(self):
        CHECKS.mkdir(parents=True, exist_ok=True)
        work = tempfile.TemporaryDirectory(prefix="terminal-view-", dir=CHECKS)
        self.addCleanup(work.cleanup)
        root = self.root = Path(work.name)
        for name in ("alpha", "beta"):
            (root / name).mkdir()
        self.env = {
            **os.environ, "HOME": str(root), "SHELL": "/bin/sh", "TERM": "xterm-256color",
            "XDG_STATE_HOME": str(root / "state"), "XDG_CONFIG_HOME": str(root / "config"),
            "WORMINAL_SHARED_SOCKET_SCOPE": f"terminal-view-{uuid.uuid4().hex}",
        }
        service = subprocess.Popen([DAEMON, "--serve"], cwd=root, env=self.env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        self.addCleanup(stop, service)
        deadline = time.monotonic() + 5
        with socket.socket(socket.AF_UNIX) as peer:
            address = f"\0worminal-workspace-v2-{os.getuid()}-{self.env['WORMINAL_SHARED_SOCKET_SCOPE']}"
            while True:
                try:
                    peer.connect(address)
                    break
                except ConnectionRefusedError:
                    if service.poll() is not None or time.monotonic() >= deadline:
                        raise
                    time.sleep(.01)
        self.master, self.slave = os.openpty()
        self.addCleanup(os.close, self.master)
        self.addCleanup(os.close, self.slave)
        self.resize(80, 24)
        self.original = termios.tcgetattr(self.slave)

    def resize(self, columns, rows):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))

    def open_view(self, *arguments, env=None):
        process = subprocess.Popen([DAEMON, "terminal", *arguments], env=env or self.env, stdin=self.slave,
                                   stdout=self.slave, stderr=self.slave, preexec_fn=controlling_tty)
        self.addCleanup(stop, process)
        self.wait_for(b"\x1b[?25h")
        return process

    def wait_for(self, expected):
        output = bytearray()
        deadline = time.monotonic() + 6
        while expected not in output:
            if not select.select([self.master], [], [], max(0, deadline - time.monotonic()))[0]:
                self.fail(f"Missing terminal output {expected!r}, received {bytes(output[-1200:])!r}")
            output.extend(os.read(self.master, 65536))
        return output

    def send(self, data):
        os.write(self.master, data)

    def detach(self, process):
        self.send(CTRL_SHIFT_Q)
        self.wait_for(b"\x1b[?1049l")
        self.assertEqual(process.wait(timeout=5), 0)
        self.assertEqual(termios.tcgetattr(self.slave), self.original)

    def test_shell_resize_switch_and_reattach(self):
        view = self.open_view()
        self.send(b"retained=first; printf 'ready-%s\\n' \"$retained\"\r")
        self.wait_for(b"ready-first")
        self.resize(67, 19)
        # The bar occupies row 1 and the 18-row PTY ends at row 19.
        self.wait_for(b"\x1b[19;1H")
        self.send(b"stty size\r")
        self.wait_for(b"18 67")

        self.send(CTRL_SHIFT_T)
        self.wait_for(b"\x1b[19;1H")
        self.send(b"retained=second; printf 'ready-%s\\n' \"$retained\"\r")
        self.wait_for(b"ready-second")
        self.send(CTRL_SHIFT_TAB)
        self.wait_for(b"ready-first")
        self.send(CTRL_TAB)
        self.wait_for(b"ready-second")
        self.detach(view)

        view = self.open_view()
        self.send(b"printf 'reattach-%s\\n' \"$retained\"\r")
        self.wait_for(b"reattach-first")
        self.detach(view)

    def test_tab_bar_order_selection_and_narrow_view(self):
        view = self.open_view()
        self.send(f"cd {shlex.quote(str(self.root / 'alpha'))}; printf '\\n'\r".encode())
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha") + RESET)
        self.send(CTRL_SHIFT_T)
        self.wait_for(tab_text(b"alpha") + RESET + b"\x1b[1;8H" + ACTIVE_TAB)
        self.send(f"cd {shlex.quote(str(self.root / 'beta'))}; printf '\\n'\r".encode())
        bar = self.wait_for(ACTIVE_TAB + tab_text(b"beta", column=8) + RESET)
        self.assertIn(tab_text(b"alpha") + RESET + b"\x1b[1;8H" + ACTIVE_TAB + tab_text(b"beta", column=8), bar)
        self.send(CTRL_SHIFT_TAB)
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha") + RESET + b"\x1b[1;8H" + IDLE_TAB + tab_text(b"beta", column=8))
        self.send(CTRL_TAB)
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", column=8) + RESET)
        self.resize(8, 19)
        self.wait_for(b"\x1b[2;1H" + ACTIVE_TAB + tab_text(b"beta", row=2))
        self.resize(8, 1)
        narrow_bar = b"\x1b[1;1H" + ACTIVE_TAB + tab_text(b"beta")
        bar = self.wait_for(narrow_bar)
        self.assertNotIn(b"\x1b[2;1H", bar.split(narrow_bar, 1)[1])
        self.resize(8, 2)
        self.wait_for(b"\x1b[2;1H")
        self.detach(view)

    def test_pinned_tabs_precede_unpinned_tabs_and_navigation_follows_them(self):
        view = self.open_view()
        self.send(f"cd {shlex.quote(str(self.root / 'alpha'))}; printf '\n'\r".encode())
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha"))
        self.send(CTRL_SHIFT_T)
        self.wait_for(tab_text(b"alpha") + RESET + b"\x1b[1;8H" + ACTIVE_TAB)
        self.send(f"cd {shlex.quote(str(self.root / 'beta'))}; printf '\n'\r".encode())
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", column=8))
        self.send(b"\x1b[100;6u")
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", star="★") + RESET + b"\x1b[1;9H" + IDLE_TAB)
        self.send(CTRL_TAB)
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha", column=9))
        self.send(CTRL_SHIFT_TAB)
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", star="★"))
        self.send(b"\x1b[100;6u")
        self.wait_for(IDLE_TAB + tab_text(b"alpha") + RESET + b"\x1b[1;8H" + ACTIVE_TAB)
        self.detach(view)

    def test_tab_mouse_and_modified_keys(self):
        view = self.open_view()
        self.send(f"cd {shlex.quote(str(self.root / 'alpha'))}; printf '\\n'\r".encode())
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha"))
        self.send(b"\x14")
        self.wait_for(tab_text(b"alpha") + RESET + b"\x1b[1;8H" + ACTIVE_TAB)
        self.send(f"cd {shlex.quote(str(self.root / 'beta'))}; printf '\\n'\r".encode())
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", column=8))
        self.send(b"\x1b[<0;2;1M\x1b[<0;2;1m")
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha"))
        self.send(b"\x1b[9;5u")
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", column=8))
        self.send(b"\x1b[27;6;9~")
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha"))
        self.send(b"\x1b[<65;2;1M")
        self.wait_for(ACTIVE_TAB + tab_text(b"beta", column=8))
        self.send(b"\x1b[<0;9;1M\x1b[<32;2;1M\x1b[<0;2;1m")
        self.wait_for(ACTIVE_TAB + tab_text(b"beta") + RESET + b"\x1b[1;7H" + IDLE_TAB + tab_text(b"alpha", column=7))
        self.send(b"\x1b[<1;9;1M")
        bar = self.wait_for(ACTIVE_TAB + tab_text(b"beta") + RESET + b"\x1b[")
        self.assertNotIn(b"alpha ", bar.split(b"\x1b[1;1H")[-1])
        self.send(b"printf 'KEY-%s\\n' OK\x1b[13u")
        self.wait_for(b"KEY-OK")
        # xterm modifyOtherKeys spelling of Ctrl+Shift+Q.
        self.send(b"\x1b[27;6;113~")
        self.wait_for(b"\x1b[?1049l")
        self.assertEqual(view.wait(timeout=5), 0)

    def test_shared_bookmark_star_and_hit_region(self):
        view = self.open_view()
        self.send(f"cd {shlex.quote(str(self.root / 'alpha'))}; printf '\\n'\r".encode())
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha"))
        self.send(b"\x1b[100;6u")
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha", star="★"))
        bookmarks = self.root / "config" / "worminal" / "bookmarks.yaml"
        self.assertIn(str(self.root / "alpha"), bookmarks.read_text())
        self.resize(2, 24)
        self.wait_for(b"\x1b[1;1H" + ACTIVE_TAB + b"  " + RESET)
        self.resize(80, 24)
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha", star="★"))
        self.send(b"\x1b[<0;2;1M\x1b[<0;2;1m")
        self.wait_for(ACTIVE_TAB + tab_text(b"alpha"))
        self.assertNotIn(str(self.root / "alpha"), bookmarks.read_text())
        self.detach(view)

    def test_bracketed_paste_keeps_hotkeys_literal(self):
        view = self.open_view()
        self.send(
            b"stty raw -echo; printf '\\033[?2004h'; "
            b"dd bs=1 count=14 2>/dev/null | od -An -tx1; stty sane\r"
        )
        self.wait_for(b"\x1b[?2004h")
        self.send(b"\x1b[200")
        self.send(b"~\x14\x1d\x1b[201~")
        self.wait_for(b"14 1d")
        self.detach(view)

    def test_master_view_shows_the_remote_workspace(self):
        # The fixture SSH runs the real bootstrap against a separate daemon scope and state, as on a host.
        env = {**self.env, "WORMINAL_TEST_DAEMON": str(DAEMON),
               "PATH": str(ROOT / "tests/fixtures/preview-master") + os.pathsep + self.env["PATH"]}
        remote = {**self.env, "WORMINAL_SHARED_SOCKET_SCOPE": master_scope(self.env["WORMINAL_SHARED_SOCKET_SCOPE"]),
                  "XDG_STATE_HOME": os.path.join(self.env["XDG_STATE_HOME"], "master-host")}
        self.addCleanup(subprocess.run, [DAEMON, "--stop"], env=remote, timeout=10,
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        view = self.open_view("--master", "preview-test", env=env)
        self.send(b"printf 'host-%s\\n' \"${XDG_STATE_HOME##*/}\"\r")
        self.wait_for(b"host-master-host")
        self.detach(view)
