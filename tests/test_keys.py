"""Check keys, mouse input, and clipboard bytes through real PTYs and the micro editor."""
from runtime import runtime_binary


from contextlib import contextmanager
import os
from pathlib import Path
import select
import shutil
import subprocess
import time
import unittest

from x11 import isolated_display


ROOT = Path(__file__).resolve().parent.parent
FRONTEND = os.environ.get("WORMINAL_FRONTEND", "worminal")
DAEMON = "worminald"


def read_bytes(stream, count):
    data = b""
    deadline = time.monotonic() + 3
    while len(data) < count and time.monotonic() < deadline:
        ready, _, _ = select.select([stream], [], [], max(0, deadline - time.monotonic()))
        if ready:
            chunk = os.read(stream.fileno(), count - len(data))
            if not chunk:
                break
            data += chunk
    return data


def read_through(stream, final):
    data = b""
    while len(data) < 40 and not data.endswith(final):
        chunk = read_bytes(stream, 1)
        if not chunk:
            break
        data += chunk
    return data


def wait_title(env, window, title):
    # PTY print output precedes parser/catalog updates. The title is a frontend
    # acknowledgment that the same catalog carrying the input modes was applied.
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        actual = subprocess.check_output(["xdotool", "getwindowname", window], env=env,
                                         text=True, timeout=max(.1, deadline - time.monotonic())).strip()
        if actual == title:
            return
        time.sleep(.01)
    raise AssertionError("frontend did not apply the ready input modes")


@contextmanager
def clipboard_owner(env, text, selection="clipboard"):
    """Keep an external UTF-8 selection alive until GTK finishes its asynchronous request."""
    owner = subprocess.Popen(["xclip", "-selection", selection, "-in", "-quiet"],
                             env=env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    try:
        owner.stdin.write(text.encode())
        owner.stdin.close()
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            ready = subprocess.run(["xclip", "-selection", selection, "-out", "-target", "UTF8_STRING"],
                                   env=env, capture_output=True, timeout=2)
            if ready.returncode == 0 and ready.stdout == text.encode():
                break
            time.sleep(.01)
        else:
            raise AssertionError("external clipboard owner did not become ready")
        yield
    finally:
        owner.terminate()
        owner.wait(timeout=2)
        owner.stderr.close()


class NavigationKeysTest(unittest.TestCase):
    @unittest.skipUnless(shutil.which("xclip"), "requires GTK and xclip")
    def test_select_all_retained_scrollback(self):
        for connection in ([], ["--master", "key-test"]):
            with self.subTest(connection=connection), isolated_display() as env:
                if connection:
                    env["PATH"] = str(ROOT / "tests/fixtures/preview-master") + os.pathsep + env["PATH"]
                    env["WORMINAL_TEST_DAEMON"] = str(runtime_binary(DAEMON))
                title = f"Worminal select all {os.getpid()}"
                lines = ["HISTORY-START é中"]
                lines += [f"row-{i:04d} retained output abcdefghijklmnopqrstuvwxyz0123456789" for i in range(1200)]
                lines += ["HISTORY-END"]
                output = "\r\n".join(lines)
                mode = f"\033]2;{title} ready\a"
                escaped = "".join(f"\\{byte:03o}" for byte in mode.encode())
                command = (f"stty raw -echo; printf '{escaped}R'; dd bs=1 count=1 >/dev/null 2>&1; sleep .2; "
                           "printf 'HISTORY-START é中\\r\\n'; i=0; "
                           "while [ $i -lt 1200 ]; do "
                           "printf 'row-%04d retained output abcdefghijklmnopqrstuvwxyz0123456789\\r\\n' $i; "
                           "i=$((i+1)); done; "
                           f"printf 'HISTORY-END{escaped}'; exec cat")
                terminal = subprocess.Popen(
                    [str(runtime_binary(FRONTEND)), *connection, "-g", "80x10", "-T", title, "-o", "-",
                     "-e", "/bin/sh", "-c", command],
                    env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                try:
                    self.assertEqual(read_bytes(terminal.stdout, len(mode.encode()) + 1), mode.encode() + b"R")
                    deadline = time.monotonic() + 5
                    window = None
                    while time.monotonic() < deadline:
                        result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", title],
                                                env=env, capture_output=True, text=True)
                        if result.returncode == 0:
                            window = result.stdout.splitlines()[0]
                            break
                        time.sleep(.01)
                    self.assertIsNotNone(window)
                    wait_title(env, window, title + " ready")
                    subprocess.run(["xdotool", "windowfocus", "--sync", window, "key", "space"],
                                   env=env, check=True)
                    self.assertEqual(read_bytes(terminal.stdout, len((output + mode).encode())),
                                     (output + mode).encode())
                    subprocess.run(["xdotool", "windowfocus", "--sync", window, "key",
                                    "--clearmodifiers", "ctrl+shift+a", "ctrl+shift+c"], env=env, check=True)
                    expected = "R" + "\n".join(lines) + "\n"
                    deadline = time.monotonic() + 3
                    copied = ""
                    while time.monotonic() < deadline:
                        result = subprocess.run(["xclip", "-selection", "clipboard", "-out"],
                                                env=env, timeout=3, text=True, capture_output=True)
                        copied = result.stdout
                        if result.returncode == 0 and copied == expected:
                            break
                        time.sleep(.01)
                    self.assertEqual(copied, expected)
                    self.assertFalse(select.select([terminal.stdout], [], [], .1)[0],
                                     "Ctrl+Shift+A leaked into terminal application input")
                finally:
                    terminal.terminate()
                    terminal.communicate(timeout=3)

    @unittest.skipUnless(shutil.which("xclip"), "xclip is not installed")
    def test_clipboard_paste_bytes(self):
        self.check_clipboard_paste([])

    @unittest.skipUnless(shutil.which("xclip"), "xclip is not installed")
    def test_master_clipboard_paste_bytes(self):
        self.check_clipboard_paste(["--master", "key-test"])

    def check_clipboard_paste(self, connection):
        with isolated_display() as env:
            if connection:
                fixtures = ROOT / "tests/fixtures" / "preview-master"
                env["PATH"] = str(fixtures) + os.pathsep + env["PATH"]
                env["WORMINAL_TEST_DAEMON"] = str(runtime_binary(DAEMON))
            for bracket in (False, True):
                title = f"Worminal clipboard {os.getpid()} {bracket}"
                mode = (b"\033[?2004h" if bracket else b"\033[?2004l")
                mode += f"\033]2;{title} ready\a".encode()
                escapes = "".join(f"\\{byte:03o}" for byte in mode)
                terminal = subprocess.Popen(
                    [str(runtime_binary(FRONTEND)), *connection, "-T", title, "-o", "-", "-e", "/bin/sh", "-c",
                     f"stty raw -echo; printf '{escapes}R'; exec cat"],
                    env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                try:
                    deadline = time.monotonic() + 5
                    window = None
                    while time.monotonic() < deadline:
                        result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", title],
                                                env=env, capture_output=True, text=True,
                                                timeout=max(.1, deadline - time.monotonic()))
                        if result.returncode == 0:
                            window = result.stdout.splitlines()[0]
                            break
                        time.sleep(.01)
                    self.assertIsNotNone(window, "clipboard window did not open")
                    wait_title(env, window, title + " ready")
                    self.assertEqual(read_bytes(terminal.stdout, len(mode) + 1), mode + b"R")
                    subprocess.run(["xdotool", "windowfocus", "--sync", window], env=env, check=True)
                    cases = ("plain", "first\nsecond\n", "first\r\nsecond\r\n",
                             "\ttext\rnext", "\033[201~\003text", "é中" * 20000)
                    for selection, shortcut in (("clipboard", "ctrl+shift+v"), ("primary", "shift+Insert")):
                        for text in cases:
                            with self.subTest(bracket=bracket, selection=selection, length=len(text)):
                                with clipboard_owner(env, text, selection):
                                    subprocess.run(["xdotool", "key", "--clearmodifiers", shortcut],
                                                   env=env, check=True)
                                    expected = (text.replace("\033", "").replace("\003", "") if bracket else
                                                text.replace("\r\n", "\n").replace("\n", "\r")).encode()
                                    if bracket:
                                        expected = b"\033[200~" + expected + b"\033[201~"
                                    actual = read_bytes(terminal.stdout, len(expected))
                                    self.assertEqual(actual, expected)
                                    self.assertFalse(select.select([terminal.stdout], [], [], .05)[0],
                                                     "paste delivered extra bytes")
                finally:
                    terminal.terminate()
                    terminal.communicate(timeout=3)

    def test_alternate_scroll_sends_cursor_keys(self):
        self.check_alternate_scroll([])

    def test_master_alternate_scroll_sends_cursor_keys(self):
        self.check_alternate_scroll(["--master", "wheel-test"])

    def check_alternate_scroll(self, connection):
        with isolated_display() as env:
            if connection:
                fixtures = ROOT / "tests/fixtures" / "preview-master"
                env["PATH"] = str(fixtures) + os.pathsep + env["PATH"]
                env["WORMINAL_TEST_DAEMON"] = str(runtime_binary(DAEMON))
            for appcursor, mouse_report in ((False, False), (True, False), (False, True)):
                title = f"Worminal alternate scroll {os.getpid()} {appcursor} {mouse_report}"
                mode = b"\033[?1049h\033[?1007h"
                if appcursor:
                    mode += b"\033[?1h"
                if mouse_report:
                    mode += b"\033[?1000h\033[?1006h"
                mode += f"\033]2;{title} ready\a".encode()
                escapes = "".join(f"\\{byte:03o}" for byte in mode)
                command = f"stty raw -echo; printf '{escapes}R'; exec cat"
                terminal = subprocess.Popen(
                    [str(runtime_binary(FRONTEND)), *connection, "-T", title, "-o", "-",
                     "-e", "/bin/sh", "-c", command],
                    env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                )
                try:
                    deadline = time.monotonic() + 5
                    window = None
                    while time.monotonic() < deadline:
                        result = subprocess.run(
                            ["xdotool", "search", "--onlyvisible", "--name", title],
                            env=env, capture_output=True, text=True,
                        )
                        if result.returncode == 0:
                            window = result.stdout.splitlines()[0]
                            break
                        time.sleep(0.05)
                    if window is None:
                        status = terminal.poll()
                        ready, _, _ = select.select([terminal.stderr], [], [], 0)
                        detail = os.read(terminal.stderr.fileno(), 4096).decode() if ready else ""
                        display = subprocess.run(["xdotool", "getdisplaygeometry"], env=env,
                                                 capture_output=True, text=True)
                        self.fail(f"Worminal did not open an X11 window: exit={status}, "
                                  f"display={env['DISPLAY']} server={display.returncode} "
                                  f"stderr={detail!r}")
                    wait_title(env, window, title + " ready")
                    self.assertEqual(read_bytes(terminal.stdout, len(mode) + 1), mode + b"R")
                    subprocess.run(["xdotool", "windowfocus", "--sync", window],
                                   env=env, check=True)
                    subprocess.run(["xdotool", "mousemove", "--window", window, "20", "80"],
                                   env=env, check=True)
                    # Tab cycling consumes the wheel even when the application owns mouse input.
                    for button in ("4", "5"):
                        subprocess.run(["xdotool", "keydown", "ctrl", "click", button,
                                        "keyup", "ctrl"], env=env, check=True)
                    self.assertEqual(read_bytes(terminal.stdout, 1), b"")
                    for button, normal, application in (
                        ("4", b"\033[A", b"\033OA"),
                        ("5", b"\033[B", b"\033OB"),
                    ):
                        with self.subTest(appcursor=appcursor, mouse_report=mouse_report,
                                          button=button):
                            subprocess.run(["xdotool", "click", button], env=env, check=True)
                            if mouse_report:
                                code = 64 if button == "4" else 65
                                self.assertRegex(read_through(terminal.stdout, b"M").decode(),
                                                 rf"^\x1b\[<{code};[0-9]+;[0-9]+M$")
                            else:
                                expected = application if appcursor else normal
                                self.assertEqual(read_bytes(terminal.stdout, len(expected)), expected)
                finally:
                    if terminal.poll() is None:
                        terminal.terminate()
                    terminal.communicate(timeout=2)

    @unittest.skipUnless(shutil.which("micro"), "micro is not installed")
    def test_ctrl_end_in_micro(self):
        path = ROOT / "build" / f"micro-key-test-{os.getpid()}.txt"
        log = ROOT / "build" / f"micro-output-{os.getpid()}"
        config = ROOT / "build" / f"micro-config-{os.getpid()}"
        config.mkdir()
        path.write_text("first\nlast")
        title = f"Worminal micro keys {os.getpid()}"
        with isolated_display() as env:
            terminal = subprocess.Popen(
                [str(runtime_binary(FRONTEND)), "-T", title, "-o", str(log), "-e", "micro",
                 "-config-dir", str(config), str(path)],
                env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
            )
            try:
                deadline = time.monotonic() + 5
                window = None
                while time.monotonic() < deadline:
                    result = subprocess.run(
                        ["xdotool", "search", "--onlyvisible", "--class",
                         "worminal"],
                        env=env, capture_output=True, text=True,
                    )
                    if result.returncode == 0:
                        window = result.stdout.splitlines()[0]
                        break
                    time.sleep(0.05)
                self.assertIsNotNone(window, "micro window did not open")
                subprocess.run(["xdotool", "windowfocus", "--sync", window],
                               env=env, check=True)
                time.sleep(1)
                for keys, letter in (("End", "X"), ("Home", "Y"),
                                     ("ctrl+End", "Z"), ("ctrl+Home", "Q")):
                    subprocess.run(["xdotool", "key", "--clearmodifiers", keys],
                                   env=env, check=True)
                    subprocess.run(["xdotool", "type", "--clearmodifiers", letter],
                                   env=env, check=True)
                if shutil.which("xclip"):
                    pasted = "pasted é中\n\tsecond line"
                    with clipboard_owner(env, pasted):
                        subprocess.run(["xdotool", "key", "--clearmodifiers", "ctrl+shift+v"],
                                       env=env, check=True)
                        time.sleep(.1)
                subprocess.run(["xdotool", "key", "--clearmodifiers", "ctrl+s", "ctrl+q"],
                               env=env, check=True)
                try:
                    terminal.wait(timeout=5)
                except subprocess.TimeoutExpired as error:
                    raise AssertionError(
                        f"micro did not exit; file contains {path.read_text()!r}; "
                        f"output {log.read_bytes()[:300]!r}"
                    ) from error
                prefix = "pasted é中\n\tsecond line" if shutil.which("xclip") else ""
                self.assertEqual(path.read_text(), "Q" + prefix + "YfirstX\nlastZ\n")
            finally:
                if terminal.poll() is None:
                    terminal.terminate()
                terminal.communicate(timeout=2)
                path.unlink(missing_ok=True)
                log.unlink(missing_ok=True)
                shutil.rmtree(config)

    def test_navigation_keys(self):
        self.check_navigation_keys([])

    def test_master_navigation_keys(self):
        self.check_navigation_keys(["--master", "key-test"])

    def check_navigation_keys(self, connection):
        cases = (
            ("slash", b"/"),
            ("ctrl+slash", b"\x1f"),
            ("ctrl+alt+slash", b"\033\x1f"),
            ("Delete", b"\033[3~"),
            ("ctrl+Delete", b"\033[3;5~"),
            ("shift+Delete", b"\033[3;2~"),
            ("KP_Delete", b"\033[3~"),
            ("ctrl+KP_Delete", b"\033[3;5~"),
            ("shift+KP_Delete", b"\033[3;2~"),
            ("ctrl+End", b"\033[1;5F"),
            ("ctrl+Home", b"\033[1;5H"),
            ("shift+End", b"\033[1;2F"),
            ("shift+Home", b"\033[1;2H"),
            ("ctrl+shift+End", b"\033[1;6F"),
        )
        # Exercise the full ASCII Control family, not individual editor bindings.
        # h (History), t/w and bare digits are Worminal shortcuts; Alt bypasses those shortcuts.
        letters = "abcdefgijklmnopqrsuvxyz"
        controls = [(f"ctrl+{c}", bytes([ord(c) - ord('a') + 1])) for c in letters]
        controls += [(f"ctrl+alt+{c}", b"\033" + bytes([ord(c) - ord('a') + 1]))
                     for c in "abcdefghijklmnopqrstuvwxyz"]
        symbols = (("space", 0), ("at", 0), ("bracketleft", 27), ("backslash", 28),
                   ("bracketright", 29), ("asciicircum", 30), ("underscore", 31),
                   ("grave", 0), ("braceleft", 27), ("bar", 28), ("braceright", 29),
                   ("asciitilde", 30), ("question", 127))
        controls += [(f"ctrl+{key}", bytes([value])) for key, value in symbols]
        controls += [(f"ctrl+alt+{key}", b"\033" + bytes([value])) for key, value in symbols]
        controls += [(f"ctrl+alt+{key}", b"\033" + bytes([value]))
                     for key, value in (("2", 0), ("3", 27), ("4", 28), ("5", 29),
                                        ("6", 30), ("7", 31), ("8", 127))]
        controls += [("ctrl+exclam", b"!")]
        cases += tuple(controls)
        with isolated_display() as env:
            if connection:
                fixtures = ROOT / "tests/fixtures" / "preview-master"
                env["PATH"] = str(fixtures) + os.pathsep + env["PATH"]
                env["WORMINAL_TEST_DAEMON"] = str(runtime_binary(DAEMON))
            for appcursor, appkeypad in ((False, False), (False, True), (True, False), (True, True)):
                title = f"Worminal keys {os.getpid()} {appcursor} {appkeypad}"
                mode = (b"\033[?1h" if appcursor else b"") + (b"\033=" if appkeypad else b"")
                mode += f"\033]2;{title} ready\a".encode()
                escapes = "".join(f"\\{byte:03o}" for byte in mode)
                command = f"stty raw -echo; printf '{escapes}R'; exec cat"
                terminal = subprocess.Popen(
                    [str(runtime_binary(FRONTEND)), *connection, "-T", title, "-o", "-",
                     "-e", "/bin/sh", "-c", command],
                    env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                )
                try:
                    deadline = time.monotonic() + 5
                    window = None
                    while time.monotonic() < deadline:
                        result = subprocess.run(
                            ["xdotool", "search", "--onlyvisible", "--name", title],
                            env=env, capture_output=True, text=True,
                        )
                        if result.returncode == 0:
                            window = result.stdout.splitlines()[0]
                            break
                        time.sleep(0.05)
                    if window is None:
                        detail = terminal.stderr.read(4096) if terminal.poll() is not None else b""
                        self.fail(f"Worminal did not open: exit={terminal.poll()}, stderr={detail!r}")
                    wait_title(env, window, title + " ready")
                    self.assertEqual(read_bytes(terminal.stdout, len(mode) + 1), mode + b"R")
                    focused = subprocess.run(["xdotool", "windowfocus", "--sync", window],
                                             env=env, capture_output=True)
                    if focused.returncode:
                        detail = terminal.stderr.read(4096) if terminal.poll() is not None else b""
                        self.fail(f"Worminal exited before focus: {terminal.poll()}, {detail!r}, "
                                  f"{focused.stderr!r}")
                    for keys, normal, application in (
                        ("Home", b"\033[H", b"\033OH"),
                        ("End", b"\033[F", b"\033OF"),
                    ):
                        with self.subTest(appcursor=appcursor, keys=keys):
                            subprocess.run(["xdotool", "key", "--clearmodifiers", keys],
                                           env=env, check=True)
                            expected = application if appcursor else normal
                            self.assertEqual(read_bytes(terminal.stdout, len(expected)), expected)
                    for keys, expected in cases:
                        with self.subTest(appcursor=appcursor, keys=keys):
                            subprocess.run(["xdotool", "key", "--clearmodifiers", keys],
                                           env=env, check=True)
                            self.assertEqual(read_bytes(terminal.stdout, len(expected)), expected)
                finally:
                    if terminal.poll() is None:
                        terminal.terminate()
                    terminal.communicate(timeout=2)
