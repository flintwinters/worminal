"""Preview protocol records, version coexistence and PTY backpressure limits."""
from runtime import CHECKS

from runtime import preloadable_daemon, runtime_binary


from functools import partial
from itertools import product
import hashlib
import json
import os
import re
import shlex
import signal
from pathlib import Path
import socket
import statistics
import struct
import subprocess
import tempfile
import time
import unittest
import uuid

from workspace_protocol import (TextReplica, number, string, catalog_records, send as wire_send,
                                wait_kind as wire_wait, packet as wire_packet)
from perf_metrics import cpu_time, memory

ROOT = Path(__file__).resolve().parent.parent
DAEMON = runtime_binary(os.environ.get("WORMINAL_TEST_PREVIEW_DAEMON", "worminald"))
send = partial(wire_send, version=2)
wait_kind = partial(wire_wait, version=2)


records = partial(catalog_records, version=2)

@unittest.skipUnless(DAEMON.exists(), "run manage.py build first")
class PreviewWorkspaceTest(unittest.TestCase):
    def test_pause_resume_and_disconnected_view_preserve_shell(self):
        tab = self.launch("stty raw -echo; printf READY; exec cat")
        self.daemon.send_signal(signal.SIGSTOP)
        try:
            send(self.peer, 3, tab, b"after-resume")
        finally:
            self.daemon.send_signal(signal.SIGCONT)
        output = b""
        while b"after-resume" not in output:
            _, chunk = wait_kind(self.peer, 14, tab)
            output += chunk
        self.peer.close()
        with self.connect() as peer:
            send(peer, 19)
            _, catalog = wait_kind(peer, 7)
            self.assertEqual([(row[0], row[1]) for row in records(catalog)], [(tab, 0)])
            send(peer, 4, tab, number(40) + number(4))
            wait_kind(peer, 10, tab)
            send(peer, 3, tab, b"still-alive")
            # Reattaching must preserve the original shell and accept new input.
            for _ in range(512):
                kind, ident, payload = wire_packet(peer, version=2)
                if kind == 9 and ident == tab:
                    text = ''.join(chr(struct.unpack_from('!I', payload, offset)[0])
                                   for offset in range(4, len(payload), 16))
                    if "still-alive" in text:
                        break
            else:
                self.fail("reattached shell did not echo input")
        self.assertIsNone(self.daemon.poll())

    def test_failed_exec_and_working_directory_leave_other_tabs_alive(self):
        healthy = self.launch("stty raw -echo; printf READY; exec cat")
        for directory, command in ((ROOT, "/worminal-missing-command"),
                                   (CHECKS / "worminal-missing-directory", "/bin/cat")):
            launch = b"".join((number(40), number(4), number(1), number(1), number(0),
                               string("failed"), string(str(directory)), string(""), string(""), string(""),
                               string(command)))
            send(self.peer, 2, payload=launch)
            failed, _ = wait_kind(self.peer, 20)
            while True:
                _, catalog = wait_kind(self.peer, 7)
                ids = [row[0] for row in records(catalog)]
                if failed not in ids:
                    self.assertIn(healthy, ids)
                    break
        send(self.peer, 3, healthy, b"SURVIVED")
        output = b""
        while b"SURVIVED" not in output:
            _, chunk = wait_kind(self.peer, 14, healthy)
            output += chunk
        self.assertIsNone(self.daemon.poll())

    def setUp(self):
        self.scope = f"preview-{os.getpid()}-{uuid.uuid4().hex}"
        self.env = {**os.environ, "WORMINAL_SHARED_SOCKET_SCOPE": self.scope, "WORMINAL_INHERIT_TEST": "inherited"}
        self.legacy = socket.socket(socket.AF_UNIX)
        self.legacy.bind(f"\0worminal-workspace-{os.getuid()}-{self.scope}")
        self.legacy.listen(1)
        self.legacy.settimeout(.05)
        self.addCleanup(self.legacy.close)
        self.daemon = subprocess.Popen([str(DAEMON), "--serve"], env=self.env,
                                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        self.addCleanup(self.stop)
        self.peer = self.connect()
        self.addCleanup(self.peer.close)

    def connect(self):
        deadline = time.monotonic() + 3
        while True:
            peer = socket.socket(socket.AF_UNIX)
            peer.settimeout(2)
            try:
                peer.connect(f"\0worminal-workspace-v2-{os.getuid()}-{self.scope}")
                return peer
            except OSError:
                peer.close()
                if time.monotonic() > deadline:
                    self.fail("preview service did not start")
                time.sleep(.01)

    def stop(self):
        self.daemon.terminate()
        self.daemon.communicate(timeout=3)

    def start_tab(self, command, directory=ROOT):
        args = ["/bin/sh", "-c", command]
        launch = b"".join((number(40), number(4), number(1), number(len(args)), number(0),
                           string("test"), string(str(directory)), string(""), string("-"), string(""),
                           *(string(arg) for arg in args)))
        send(self.peer, 1, payload=launch)
        tab, _ = wait_kind(self.peer, 20)
        wait_kind(self.peer, 7)
        return tab

    def launch(self, command):
        tab = self.start_tab(command)
        output = b""
        marker = b"READY:inherited" if "WORMINAL_INHERIT_TEST" in command else b"READY"
        while marker not in output:
            _, chunk = wait_kind(self.peer, 14, tab)
            output += chunk
        if "WORMINAL_INHERIT_TEST" in command:
            self.assertIn(b"READY:inherited", output)
        return tab

    def test_browser_records_have_no_pty_and_saved_links_survive_attach(self):
        send(self.peer, 17, payload=string("https://example.invalid/first"))
        tab, _ = wait_kind(self.peer, 20)
        _, catalog = wait_kind(self.peer, 7)
        self.assertEqual(records(catalog)[0][:3], (tab, 1, "https://example.invalid/first"))
        children = Path(f"/proc/{self.daemon.pid}/task/{self.daemon.pid}/children").read_text().strip()
        self.assertEqual(children, "")
        # Terminal-only operations cannot manufacture a PTY for a browser record.
        send(self.peer, 4, tab, number(100) + number(20))
        send(self.peer, 3, tab, b"ignored")
        send(self.peer, 6, tab, number(1) + number(3))
        with self.connect() as peer:
            send(peer, 19)
            _, catalog = wait_kind(peer, 7)
            self.assertEqual(len(records(catalog)), 1)
            send(peer, 18, tab, string("https://example.invalid/second"))
            _, catalog = wait_kind(self.peer, 7)
            self.assertEqual(records(catalog)[0][2], "https://example.invalid/second")
        terminal = self.launch("stty raw -echo; printf READY; exec cat")
        send(self.peer, 5, tab)
        _, catalog = wait_kind(self.peer, 7)
        self.assertEqual([(row[0], row[1]) for row in records(catalog)], [(terminal, 0)])
        with self.assertRaises(socket.timeout):
            self.legacy.accept()

    def test_remote_environment_and_deferred_input_order(self):
        command = ('stty raw -echo; printf "READY:$WORMINAL_INHERIT_TEST"; sleep .1; '
                   'dd bs=1024 count=64 iflag=fullblock 2>/dev/null | sha256sum; sleep 1')
        tab = self.launch(command)
        import hashlib
        payload = bytes(range(256)) * 256
        send(self.peer, 3, tab, payload)
        output = b""
        digest = hashlib.sha256(payload).hexdigest().encode()
        while digest not in output:
            _, chunk = wait_kind(self.peer, 14, tab)
            output += chunk
        self.assertIn(digest, output)

    def test_browser_command_converts_calling_terminal_and_preserves_order(self):
        cases = (("https://example.invalid/converted", "https://example.invalid/converted"),
                 ("about:blank", "about:blank"), ("data:text/plain,hello", "data:text/plain,hello"),
                 ("custom+app:item", "custom+app:item"),
                 ("youtube.com", "https://youtube.com"),
                 ("example.invalid/watch?v=1#part", "https://example.invalid/watch?v=1#part"),
                 ("example.invalid:8443/path", "https://example.invalid:8443/path"),
                 ("localhost:8080", "https://localhost:8080"),
                 ("127.0.0.1:8080/path", "https://127.0.0.1:8080/path"),
                 ("[::1]:8080/path", "https://[::1]:8080/path"),
                 (str(ROOT), ROOT.as_uri()))
        for executable, (url, expected) in product((DAEMON, runtime_binary("worminal")), cases):
            with self.subTest(executable=executable.name, url=url):
                self.assert_browser_conversion(executable, url, expected)

    def test_browser_command_converts_to_ssh_proxy_recipe(self):
        for executable in (DAEMON, runtime_binary("worminal")):
            with self.subTest(executable=executable.name):
                self.assert_browser_conversion(executable, "user@192.0.2.1",
                                               "worminal-ssh-proxy:user@192.0.2.1/about:blank",
                                               option="--ssh-web-proxy")

    def test_browser_command_without_a_target_opens_the_browser_home(self):
        for executable in (DAEMON, runtime_binary("worminal")):
            with self.subTest(executable=executable.name):
                self.assert_browser_conversion(executable, None, "about:blank")

    def assert_browser_conversion(self, executable, target, expected, directory=ROOT, option="--new-browser-tab"):
        command = "cd " + shlex.quote(str(directory)) + " && " + shlex.join([str(executable), option])
        if target is not None: command += " " + shlex.quote(target)
        tab = self.launch("stty raw -echo; printf READY; dd bs=1 count=1 >/dev/null 2>&1; "
                          + command + "; sleep 30")
        other = self.launch("stty raw -echo; printf READY; exec cat")
        send(self.peer, 3, tab, b"x")
        for _ in range(512):
            _, payload = wait_kind(self.peer, 7)
            rows = records(payload)
            converted = next((row for row in rows if row[0] == tab and row[1] == 1), None)
            if converted:
                self.assertEqual(converted[2], expected)
                identities = [row[0] for row in rows]
                self.assertLess(identities.index(tab), identities.index(other))
                self.assertEqual(next(row for row in rows if row[0] == other)[1], 0)
                break
        else:
            self.fail("calling terminal was not converted")
        send(self.peer, 3, other, b"still-live")
        output = b""
        while b"still-live" not in output:
            _, chunk = wait_kind(self.peer, 14, other)
            output += chunk

    def test_browser_command_encodes_paths_in_the_callers_working_directory(self):
        checks = CHECKS
        checks.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="browser-path- #?% ü", dir=checks) as temporary:
            directory = Path(temporary)
            special = directory / "page #?% ü.html"
            special.write_text("<title>Local page</title>")
            plain = directory / "plain.html"
            plain.write_text("<title>Plain page</title>")
            (directory / "youtube.com").write_text("Local file wins over a bare hostname")
            (directory / "broken.example").symlink_to("missing.html")
            cases = ((str(directory), directory.as_uri()),
                     (str(special), special.as_uri()), (special.name, special.as_uri()),
                     ("./" + special.name, special.as_uri()), (plain.name, plain.as_uri()),
                     (special.as_uri(), special.as_uri()),
                     ("./missing.html", directory.as_uri() + "/./missing.html"),
                     ("../missing.html", directory.as_uri() + "/../missing.html"),
                     ("youtube.com", (directory / "youtube.com").as_uri()),
                     ("broken.example", (directory / "broken.example").as_uri()))
            for executable, (target, expected) in product((DAEMON, runtime_binary("worminal")), cases):
                with self.subTest(executable=executable.name, target=target):
                    self.assert_browser_conversion(executable, target, expected, directory)

    def test_browser_command_outside_a_terminal_is_rejected(self):
        for executable in (DAEMON, runtime_binary("worminal")):
            with self.subTest(executable=executable.name):
                env = {key: value for key, value in self.env.items()
                       if key not in ("DISPLAY", "WAYLAND_DISPLAY")}
                result = subprocess.run([str(executable), "--new-browser-tab", "about:blank"], env=env,
                                        capture_output=True, timeout=5)
                self.assertEqual(result.returncode, 1)
                self.assertIn(b"Open worminal", result.stderr)
                self.assertIn(b"keep WORMINAL_SHARED_SOCKET_SCOPE unchanged", result.stderr)
                self.assertNotIn(b"Invalid browser URL", result.stderr)

    def test_empty_browser_url_keeps_the_calling_terminal(self):
        command = shlex.quote(str(DAEMON)) + " --new-browser-tab ''"
        tab = self.launch("stty raw -echo; printf READY; dd bs=1 count=1 >/dev/null 2>&1; "
                          + command + "; exec cat")
        send(self.peer, 3, tab, b"x")
        output = b""
        while b"Invalid browser URL" not in output:
            _, chunk = wait_kind(self.peer, 14, tab)
            output += chunk
        send(self.peer, 19)
        _, payload = wait_kind(self.peer, 7)
        self.assertEqual([(row[0], row[1]) for row in records(payload)], [(tab, 0)])
        self.assertNotIn(b"Open worminal", output)

    def test_input_reply_frame_precedes_its_mode_catalog(self):
        # Catalog titles are also frontend readiness barriers. A client must not
        # see a new input mode while its imported alternate screen is stale.
        code = ("import os\nos.write(1,b'READY')\n"
                "for i in range(12):\n"
                " os.read(0,1)\n"
                " mode = 'h' if i%2==0 else 'l'\n"
                " os.write(1,f'\\x1b[?1049{mode}\\x1b]2;mode-{i}\\a'.encode())\n"
                "os.read(0,1)\n")
        tab = self.launch("stty raw -echo; exec python3 -u -c " + shlex.quote(code))
        alternate = 0
        for index in range(12):
            send(self.peer, 3, tab, b"x")
            for _ in range(512):
                kind, identity, payload = wire_packet(self.peer, version=2)
                if identity == tab and kind == 8:
                    alternate = struct.unpack("!6I", payload)[5]
                if kind == 7 and records(payload)[0][5] == f"mode-{index}":
                    self.assertEqual(alternate, int(index % 2 == 0),
                                     "mode catalog preceded its corresponding frame")
                    break
            else:
                self.fail("missing mode catalog")

    def test_redundant_catalog_operations_do_not_broadcast(self):
        # A redraw can set a title/style repeatedly and hide/show the cursor
        # without changing the catalog clients should see at its boundary.
        code = ("import os\nos.write(1,b'READY')\n"
                "for i in range(12):\n"
                " os.read(0,1)\n"
                " os.write(1,b'\\x1b[?25l\\x1b[?25h\\x1b[2 q\\x1b]2;test\\aCYCLE')\n"
                "os.read(0,1)\n")
        tab = self.launch("stty raw -echo; exec python3 -u -c " + shlex.quote(code))
        self.peer.settimeout(.05)
        try:
            while True:
                wire_packet(self.peer, version=2)
        except socket.timeout:
            pass
        self.peer.settimeout(2)
        catalogs, catalog_bytes = 0, 0

        def observe(kind, payload):
            nonlocal catalogs, catalog_bytes
            if kind == 7:
                catalogs += 1
                catalog_bytes += 16 + len(payload)

        for _ in range(12):
            send(self.peer, 3, tab, b"x")
            printed = b""
            while True:
                kind, identity, payload = wire_packet(self.peer, version=2)
                observe(kind, payload)
                if kind == 14 and identity == tab:
                    printed += payload
                if b"CYCLE" in printed:
                    break
        self.peer.settimeout(.1)
        try:
            while True:
                kind, _, payload = wire_packet(self.peer, version=2)
                observe(kind, payload)
        except socket.timeout:
            pass
        print(f"12 unchanged redraw catalogs: {catalogs} packets / {catalog_bytes} bytes")
        self.assertEqual(catalogs, 0, "parser operations rebroadcast unchanged tab state")

    def test_frame_transport_flush_contains_completion(self):
        self.peer.close()
        self.stop()
        checks = CHECKS
        checks.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="frame-transport-", dir=checks) as directory:
            library, log = Path(directory) / "transport.so", Path(directory) / "send.log"
            subprocess.run(["cc", "-shared", "-fPIC", "-Wall", "-Wextra", "-o", str(library),
                            str(ROOT / "tests/service_transport.c"), "-ldl"], check=True)
            self.daemon = subprocess.Popen([str(preloadable_daemon()), "--serve"],
                                           env={**self.env, "LD_PRELOAD": str(library),
                                                "WORMINAL_TEST_SEND_LOG": str(log)},
                                           stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            self.peer = self.connect()
            self.addCleanup(self.peer.close)
            self.launch("stty raw -echo; printf READY; exec cat")
            # An attach catalog is an ordered barrier after the launch frame.
            send(self.peer, 19)
            wait_kind(self.peer, 7)
            calls = [tuple(map(int, line.split())) for line in log.read_text().splitlines()]
            frames = [(first, last, size) for first, last, size in calls if first == 8]
            print(f"Frame flushes: {len(frames)} starts; "
                  f"{sum(last == 10 for _, last, _ in frames)} include completion")
            self.assertTrue(frames, "no frame transport calls recorded")
            self.assertTrue(all(last == 10 for _, last, _ in frames),
                            "frame header flushed before rows and completion were queued")
            self.stop()

    def test_row_spans_transport_a_sparse_response_after_negotiation(self):
        send(self.peer, 28, payload=number(9))
        tab = self.launch("stty raw -echo; printf READY; dd bs=1 count=1 >/dev/null 2>&1; "
                          "printf '\\033[HX'; exec sleep 30")
        replica = TextReplica(40, 4)
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            kind, identity, payload = wire_packet(self.peer, version=2)
            if identity == tab and replica.apply(kind, payload) and replica.lines[0].startswith('READY'):
                break
        else:
            self.fail('initial replica did not become ready')
        send(self.peer, 3, tab, b'x')
        kinds = []
        while True:
            kind, identity, payload = wire_packet(self.peer, version=2)
            if identity != tab:
                continue
            if kind in (8, 9, 10, 29, 32):
                kinds.append(kind)
            if kind == 32:
                self.assertEqual(len(payload), 24, 'single-cell span must contain row, column and one cell')
                self.assertEqual(struct.unpack_from('!2I', payload), (0, 0))
            if replica.apply(kind, payload) and replica.lines[0].startswith('XEADY'):
                break
        self.assertEqual(kinds, [8, 32, 10])

    def test_unchanged_redraw_rows_do_not_replicate(self):
        code = ("import os\nrows=['READY fixed','café 界','unchanged','last']\n"
                "rows=[r.encode() for r in rows]\n"
                "def render():\n"
                " os.write(1,b'\\x1b[H'+b'\\r\\n'.join(b'\\x1b[2K'+r for r in rows))\n"
                "render(); os.write(1,b'\\x1b]2;paint-ready\\a')\n"
                "for i in range(3):\n"
                " os.read(0,1)\n"
                " if i==1: rows[1]=b'\\x1b[31m'+rows[1]+b'\\x1b[0m'\n"
                " render(); os.write(1,f'\\x1b]2;paint-{i}\\a'.encode())\n"
                "os.read(0,1)\n")
        tab = self.launch("stty raw -echo; exec python3 -u -c " + shlex.quote(code))
        wait_kind(self.peer, 7)
        counts = []
        for index in range(3):
            send(self.peer, 3, tab, b"x")
            rows = []
            while True:
                kind, identity, payload = wire_packet(self.peer, version=2)
                if identity == tab and kind == 9:
                    rows.append(payload)
                if kind == 7 and records(payload)[0][5] == f"paint-{index}":
                    break  # Catalogs follow their corresponding complete frame.
            counts.append(len(rows))
            if index == 1 and len(rows) == 1:
                self.assertEqual(struct.unpack_from("!I", rows[0])[0], 1)
                self.assertEqual(struct.unpack_from("!4I", rows[0], 4)[2], 1,
                                 "attribute-only change was lost")
        print(f"Rows for identical / color-only / identical redraws: {counts}")
        self.assertEqual(counts, [0, 1, 0])
        # A new controller still needs every row, even with no further PTY writes.
        with self.connect() as peer:
            send(peer, 19)
            wait_kind(peer, 7)
            send(peer, 4, tab, number(40) + number(4))
            rows = []
            while True:
                kind, _, payload = wire_packet(peer, version=2)
                if kind == 9:
                    rows.append(struct.unpack_from("!I", payload)[0])
                if kind == 10:
                    break
            self.assertEqual(rows, [0, 1, 2, 3], "new controller received an incomplete snapshot")

    def test_scroll_at_boundary_does_not_replicate_rows(self):
        tab = self.launch("stty raw -echo; printf READY; exec cat")
        wait_kind(self.peer, 10, tab)
        rows = 0
        for index in range(12):
            send(self.peer, 6, tab, number(index % 2) + number(3))
            while True:
                kind, identity, _ = wire_packet(self.peer, version=2)
                if identity == tab and kind == 9:
                    rows += 1
                if identity == tab and kind == 10:
                    break
        print(f"Rows for 12 wheel events with no scrollback: {rows}")
        self.assertEqual(rows, 0, "scrolling a stationary viewport sent full screen snapshots")

    def check_scrolling_row_moves(self, negotiated):
        if negotiated:
            send(self.peer, 28, payload=number(1))
        code = ("import os\nos.write(1,'READY\\r\\none界\\r\\ntwo\\r\\nthree'.encode())\n"
                "os.write(1,b'\\x1b]2;copy-ready\\a')\n"
                "os.read(0,1); os.write(1,b'\\r\\nNEW-UP\\x1b]2;copy-up\\a')\n"
                "os.read(0,1); os.write(1,b'\\x1b[H\\x1b[LNEW-DOWN\\x1b]2;copy-down\\a')\n"
                "os.read(0,1)\n")
        tab = self.launch("stty raw -echo; exec python3 -u -c " + shlex.quote(code))
        screen = [None] * 4

        def frame_until(title):
            moves, rows = [], []
            while True:
                kind, identity, payload = wire_packet(self.peer, version=2)
                if identity == tab and kind == 9:
                    row, = struct.unpack_from("!I", payload)
                    screen[row] = [struct.unpack_from("!4I", payload, offset)
                                   for offset in range(4, len(payload), 16)]
                    rows.append(row)
                elif identity == tab and kind == 29:
                    source, destination, count = struct.unpack("!3I", payload)
                    self.assertTrue(0 < count <= 4 and source <= 4 - count and destination <= 4 - count)
                    screen[destination:destination + count] = [r[:] for r in screen[source:source + count]]
                    moves.append((source, destination, count))
                if kind == 7 and records(payload)[0][5] == title:
                    return moves, rows

        frame_until("copy-ready")
        original = [r[:] for r in screen]
        send(self.peer, 3, tab, b"x")
        moves, rows = frame_until("copy-up")
        self.assertEqual(screen[:3], original[1:], "scroll-up lost Unicode cells or attributes")
        self.assertEqual(moves, [(1, 0, 3)] if negotiated else [])
        self.assertEqual(rows, [3] if negotiated else [0, 1, 2, 3])
        previous = [r[:] for r in screen]
        send(self.peer, 3, tab, b"x")
        moves, rows = frame_until("copy-down")
        self.assertEqual(screen[1:], previous[:3], "overlapping downward move corrupted cells")
        self.assertEqual(moves, [(0, 1, 3)] if negotiated else [])
        self.assertEqual(rows, [0] if negotiated else [0, 1, 2, 3])

    def test_scrolling_uses_negotiated_row_moves(self):
        self.check_scrolling_row_moves(True)

    def test_scrolling_preserves_legacy_row_packets_without_negotiation(self):
        self.check_scrolling_row_moves(False)

    def test_synchronized_redraw_freezes_its_metadata_without_blocking_other_tabs(self):
        code = ("import os\nos.write(1,b'READY\\x1b]2;stable\\a')\n"
                "os.read(0,1)\n"
                "os.write(1,b'\\x1b[?2026h\\x1b[?25l\\x1b[Hpartial\\x1b]2;partial\\a')\n"
                "os.read(0,1)\n"
                "os.write(1,b'\\x1b[H\\x1b[2KCOMPLETE\\x1b[?25h\\x1b]2;complete\\a\\x1b[?2026l')\n"
                "os.read(0,1)\n")
        tab = self.launch('stty raw -echo; exec python3 -u -c ' + shlex.quote(code))
        wait_kind(self.peer, 7)
        other = self.launch("stty raw -echo; printf READY; dd bs=1 count=1 >/dev/null 2>&1; "
                            "printf '\\033]2;other-changed\\a'; exec cat")
        wait_kind(self.peer, 10, other)
        send(self.peer, 3, tab, b'x')
        printed = b''
        while b'\x1b]2;partial\a' not in printed:
            _, chunk = wait_kind(self.peer, 14, tab)
            printed += chunk
        send(self.peer, 3, other, b'x')
        while True:
            kind, identity, payload = wire_packet(self.peer, version=2)
            self.assertFalse(identity == tab and kind in (8, 9, 10), 'partial redraw escaped its gate')
            if kind == 7:
                titles = {record[0]: record[5] for record in records(payload)}
                self.assertEqual(titles[tab], 'stable', 'transient redraw metadata was published')
                if titles[other] == 'other-changed':
                    break
        # Explicit snapshots and catalog queries also respect the same gate.
        with self.connect() as peer:
            send(peer, 19)
            _, payload = wait_kind(peer, 7)
            self.assertEqual(records(payload)[0][5], 'stable')
            send(peer, 4, tab, number(40) + number(4))
            send(peer, 3, tab, b'y')
            rows = []
            first = ''
            while True:
                kind, identity, payload = wire_packet(peer, version=2)
                if identity == tab and kind == 9:
                    row, = struct.unpack_from('!I', payload)
                    rows.append(row)
                    if not row:
                        first = ''.join(chr(struct.unpack_from('!I', payload, offset)[0])
                                        for offset in range(4, len(payload), 16))
                if kind == 7 and records(payload)[0][5] == 'complete':
                    break
            self.assertEqual(rows, [0, 1, 2, 3], 'deferred ownership claim lost its full snapshot')
            self.assertTrue(first.startswith('COMPLETE'))

    def test_synchronized_redraw_timeout_publishes_without_pty_activity_or_busy_wait(self):
        code = ("import os\nos.write(1,b'READY')\nos.read(0,1)\n"
                "os.write(1,b'\\x1b[?2026h\\x1b[HRECOVERED\\x1b]2;held\\a')\n"
                "os.read(0,1)\n")
        tab = self.launch('stty raw -echo; exec python3 -u -c ' + shlex.quote(code))
        wait_kind(self.peer, 10, tab)
        started = time.monotonic()
        before_cpu = cpu_time(self.daemon.pid)
        send(self.peer, 3, tab, b'x')
        visible = False
        while True:
            kind, identity, payload = wire_packet(self.peer, version=2)
            if identity == tab and kind == 9 and struct.unpack_from('!I', payload)[0] == 0:
                text = ''.join(chr(struct.unpack_from('!I', payload, offset)[0])
                               for offset in range(4, len(payload), 16))
                visible = text.startswith('RECOVERED')
            if visible and kind == 10 and identity == tab:
                break
        elapsed = time.monotonic() - started
        self.assertGreater(elapsed, .09, 'redraw was published before its bounded hold expired')
        self.assertLess(elapsed, .75, 'a missing end marker froze the view')
        self.assertLess(cpu_time(self.daemon.pid) - before_cpu, .08, 'render gate busy-waited')
        _, payload = wait_kind(self.peer, 7)
        self.assertEqual(records(payload)[0][5], 'held')

    def test_input_without_local_echo_does_not_send_an_empty_frame(self):
        tab = self.launch('stty raw -echo; printf READY; exec sleep 30')
        wait_kind(self.peer, 10, tab)
        send(self.peer, 3, tab, b'x')
        send(self.peer, 19)  # Ordered barrier after input, with no child output possible.
        while True:
            kind, identity, _ = wire_packet(self.peer, version=2)
            self.assertFalse(identity == tab and kind in (8, 9, 10), 'input generated an unchanged frame')
            if kind == 7:
                break

        with self.connect() as peer:
            send(peer, 19)
            wait_kind(peer, 7)
            send(peer, 3, tab, b'y')  # Input can claim a tab even when the child is silent.
            rows = []
            while True:
                kind, identity, payload = wire_packet(peer, version=2)
                if identity == tab and kind == 9:
                    rows.append(struct.unpack_from('!I', payload)[0])
                if identity == tab and kind == 10:
                    break
            self.assertEqual(rows, [0, 1, 2, 3])

    def test_synchronized_redraw_keeps_parser_replies_live(self):
        code = ("import os\nos.write(1,b'READY')\nos.read(0,1)\n"
                "os.write(1,b'\\x1b[?2026h\\x1b[6n')\n"
                "reply=b''\nwhile not reply.endswith(b'R'): reply+=os.read(0,32)\n"
                "os.write(1,b'\\x1b[HREPLIED\\x1b[?2026l\\x1b]2;replied\\a')\n"
                "os.read(0,1)\n")
        tab = self.launch('stty raw -echo; exec python3 -u -c ' + shlex.quote(code))
        wait_kind(self.peer, 10, tab)
        send(self.peer, 3, tab, b'x')
        visible = False
        while True:
            kind, identity, payload = wire_packet(self.peer, version=2)
            if identity == tab and kind == 9 and struct.unpack_from('!I', payload)[0] == 0:
                visible = ''.join(chr(struct.unpack_from('!I', payload, offset)[0])
                                  for offset in range(4, len(payload), 16)).startswith('REPLIED')
            if kind == 7 and records(payload)[0][5] == 'replied':
                break
        self.assertTrue(visible, 'render deferral blocked the parser reply or its final frame')

    def test_unchanged_frame_preserves_a_partially_sent_snapshot(self):
        checks = CHECKS
        checks.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='frame-queue-', dir=checks) as directory:
            marker = Path(directory) / 'raw-ready'
            code = ("import os,tty\nfrom pathlib import Path\ntty.setraw(0)\n"
                    f"Path({str(marker)!r}).touch()\n"
                    "os.read(0,1); os.write(1,b'\\x1b]2;finished\\a'); os.read(0,1)\n")
            args = ['python3', '-u', '-c', code]
            payload = b''.join((number(400), number(200), number(1), number(len(args)), number(0),
                                string('queue'), string(str(ROOT)), string(''), string(''), string(''),
                                *(string(arg) for arg in args)))
            send(self.peer, 1, payload=payload)
            tab = None
            rows, frames, finished = 0, 0, 0
            while rows < 70:
                kind, identity, _ = wire_packet(self.peer, version=2)
                if kind == 8:
                    tab = identity
                    frames += 1
                if kind == 9:
                    rows += 1
            # The 1.28 MiB snapshot exceeds the Unix socket's send buffer.
            # Stop reading midway so a no-op redraw must retain its queued tail.
            deadline = time.monotonic() + 3
            while not marker.exists():
                if time.monotonic() > deadline:
                    self.fail('raw PTY fixture did not become ready')
                time.sleep(.001)
            send(self.peer, 3, tab, b'x')
            with self.connect() as observer:
                while True:
                    send(observer, 19)
                    _, catalog = wait_kind(observer, 7)
                    if records(catalog)[0][5] == 'finished':
                        break
                    if time.monotonic() > deadline:
                        self.fail('blocked display output prevented the no-op update')
                    time.sleep(.001)
            while True:
                kind, identity, payload = wire_packet(self.peer, version=2)
                if identity == tab:
                    frames += kind == 8
                    rows += kind == 9
                    finished += kind == 10
                if kind == 7 and records(payload)[0][5] == 'finished':
                    break
            self.assertEqual((frames, rows, finished), (1, 200, 1),
                             'unchanged frame corrupted queued bytes or added a redundant frame')

    def test_stale_resize_cannot_reclaim_another_controller(self):
        tab = self.launch("stty raw -echo; printf READY; exec cat")
        with self.connect() as peer:
            send(peer, 19)
            wait_kind(peer, 7)
            send(peer, 4, tab, number(40) + number(4))
            wait_kind(peer, 10, tab)
            wait_kind(self.peer, 15, tab)
            send(self.peer, 23, tab, number(39) + number(4))
            send(self.peer, 19)
            wait_kind(self.peer, 7)  # Same-stream barrier after the stale allocation.
            send(peer, 19)
            kind, _, _ = wire_packet(peer, version=2)
            self.assertEqual(kind, 7, "stale resize released the new controller")

    def test_new_tab_output_frame_latency(self):
        # A separately paced tab keeps the shared batching clock active.
        background = ("import os,time\nos.write(1,b'READY'); i=0\nwhile True:\n"
                      " os.write(1,b'\\x1b[H'+bytes([46+i%2])); i+=1; time.sleep(.004)\n")
        self.launch(f"exec python3 -u -c {shlex.quote(background)}")
        samples, frames, count = [], 0, 40
        started_cpu = cpu_time(self.daemon.pid)
        for _ in range(count):
            tab = self.start_tab("printf READY; exec cat")
            started, visible, row_text, stream = None, False, b"", b""
            for _ in range(10000):
                kind, identity, payload = wire_packet(self.peer, version=2)
                observed = time.monotonic_ns()
                if identity != tab:
                    continue
                if kind == 14:
                    stream += payload
                    if b"READY" in stream and started is None:
                        started = observed
                elif kind == 9 and len(payload) >= 84 and struct.unpack_from("!I", payload)[0] == 0:
                    row_text = bytes(struct.unpack_from("!I", payload, 4 + 16 * x)[0] for x in range(5))
                    visible = row_text == b"READY"
                elif kind == 10:
                    frames += 1
                    if visible and started is not None:
                        samples.append((observed - started) / 1e6)
                        break
            else:
                self.fail(f"new terminal {tab} output missing: print={started is not None}, row={row_text!r}")
            send(self.peer, 5, tab)
        self.assertEqual(len(samples), count)
        ordered = sorted(samples)
        result = {"samples_ms": samples, "n": len(samples), "frames": frames,
                  "median_ms": statistics.median(samples), "p95_ms": ordered[(95 * len(samples) + 99) // 100 - 1],
                  "daemon_sha256": hashlib.sha256(DAEMON.read_bytes()).hexdigest(),
                  "daemon_cpu_ms": (cpu_time(self.daemon.pid) - started_cpu) * 1000,
                  "cpu_resolution_ms": 1000 / os.sysconf("SC_CLK_TCK"),
                  "daemon_memory": memory({self.daemon.pid}),
                  "notes": "New tab first PTY print to complete matching frame; another tab writes every 4 ms. "
                           "Includes no GTK paint, keyboard input or physical display."}
        label = os.environ.get("WORMINAL_FRAME_PERF_NAME", "candidate")
        path = CHECKS / f"new-tab-output-latency-{label}.json"
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps(result, indent=2) + "\n")
        print(f"{label} new-tab output to frame: median {result['median_ms']:.2f} ms, "
              f"p95 {result['p95_ms']:.2f} ms; {path.relative_to(ROOT)}")

    def test_paced_output_frame_latency(self):
        # The second write arrives near the previous frame's deadline. No
        # WIRE_INPUT is sent: this measures the ordinary output batching path.
        count = 40
        code = ("import os,time\nos.write(1,b'READY')\n"
                f"for i in range({count}):\n"
                " time.sleep(.030)\n os.write(1,f'\\x1b[HS{i:03d}A'.encode())\n"
                " time.sleep(.014)\n os.write(1,f'\\x1b[HS{i:03d}B'.encode())\n"
                "os.read(0,1)\n")
        tab = self.launch("stty raw -echo; exec python3 -u -c " + shlex.quote(code))
        pending, samples, stream, visible = {}, [], b"", b""
        started_cpu, frames = cpu_time(self.daemon.pid), 0
        while True:
            kind, identity, payload = wire_packet(self.peer, version=2)
            observed = time.monotonic_ns()
            if identity != tab:
                continue
            if kind == 14:
                stream += payload
                matches = list(re.finditer(rb"\x1b\[H(S\d{3}B)", stream))
                for match in matches:
                    pending[match[1]] = observed
                stream = stream[matches[-1].end():] if matches else stream[-16:]
            elif kind == 9 and len(payload) >= 84 and struct.unpack_from("!I", payload)[0] == 0:
                visible = bytes(struct.unpack_from("!I", payload, 4 + 16 * x)[0] for x in range(5))
            elif kind == 10:
                frames += 1
                if visible in pending:
                    samples.append((observed - pending.pop(visible)) / 1e6)
                    if visible == f"S{count - 1:03d}B".encode():
                        break
        self.assertTrue(samples)
        ordered = sorted(samples)
        result = {"samples_ms": samples, "n": len(samples), "writes": count,
                  "frames": frames, "daemon_cpu_ms": (cpu_time(self.daemon.pid) - started_cpu) * 1000,
                  "cpu_resolution_ms": 1000 / os.sysconf("SC_CLK_TCK"),
                  "daemon_memory": memory({self.daemon.pid}),
                  "median_ms": statistics.median(samples), "p95_ms": ordered[(95 * len(samples) + 99) // 100 - 1]}
        label = os.environ.get("WORMINAL_FRAME_PERF_NAME", "candidate")
        directory = CHECKS
        directory.mkdir(exist_ok=True)
        path = directory / f"frame-output-latency-{label}.json"
        path.write_text(json.dumps(result, indent=2) + "\n")
        print(f"{label} PTY output to complete frame: median {result['median_ms']:.2f} ms, "
              f"p95 {result['p95_ms']:.2f} ms (n={len(samples)}/{count}); {path.relative_to(ROOT)}")
        print(f"  {frames} frames; daemon CPU {result['daemon_cpu_ms']:.1f} ms; "
              f"PSS {result['daemon_memory']['pss_kib']} KiB")

    def test_queue_saturation_stops_only_affected_tab(self):
        blocked = self.launch("stty raw -echo; printf READY; exec sleep 30")
        for _ in range(18):
            send(self.peer, 3, blocked, b"x" * 65536)
        wait_kind(self.peer, 16, blocked)
        _, catalog = wait_kind(self.peer, 7)
        self.assertEqual(records(catalog), [])
        tab = self.launch("stty raw -echo; printf READY; exec cat")
        send(self.peer, 3, tab, b"responsive")
        output = b""
        while b"responsive" not in output:
            _, chunk = wait_kind(self.peer, 14, tab)
            output += chunk
        self.assertIsNone(self.daemon.poll())


class ServiceDiagnosticsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        checks = CHECKS
        checks.mkdir(parents=True, exist_ok=True)
        cls.directory = tempfile.TemporaryDirectory(prefix="service-fault-", dir=checks)
        cls.addClassCleanup(cls.directory.cleanup)
        cls.library = Path(cls.directory.name) / "fault.so"
        subprocess.run(["cc", "-shared", "-fPIC", "-Wall", "-Wextra", "-o", str(cls.library),
                        str(ROOT / "tests/service_fault.c"), "-ldl"], check=True)

    def environment(self):
        return {**os.environ, "LD_PRELOAD": str(self.library),
                "WORMINAL_SHARED_SOCKET_SCOPE": f"diagnostics-{uuid.uuid4().hex}"}

    def test_event_loop_failure_records_operation_and_errno(self):
        result = subprocess.run([str(preloadable_daemon()), "--serve"],
                                env={**self.environment(), "WORMINAL_TEST_PPOLL_FAILURE": "1"},
                                capture_output=True, text=True, timeout=3)
        self.assertEqual(result.returncode, 1)
        self.assertIn("JOURNAL[5] Workspace service started (protocol 2)", result.stderr)
        operation = "ppoll"
        self.assertIn(f"JOURNAL[3] workspace {operation} failed:", result.stderr)
        self.assertIn("(errno 9)", result.stderr)
        self.assertIn("JOURNAL[3] Workspace service exited with status 1", result.stderr)

    def test_fatal_pty_failure_is_reported_to_journal_and_stderr(self):
        env = self.environment()
        service = subprocess.Popen([str(preloadable_daemon()), "--serve"], env=env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 3
            with socket.socket(socket.AF_UNIX) as peer:
                while True:
                    try:
                        peer.connect(f"\0worminal-workspace-v2-{os.getuid()}-"
                                     + env['WORMINAL_SHARED_SOCKET_SCOPE'])
                        break
                    except ConnectionRefusedError:
                        if time.monotonic() >= deadline:
                            self.fail("diagnostic daemon did not start")
                        time.sleep(.01)
                launch = b"".join((number(40), number(4), number(1), number(0), number(0),
                                   string("test"), string(str(ROOT)), string(""), string(""), string("")))
                send(peer, 1, payload=launch)
                _, errors = service.communicate(timeout=3)
            self.assertEqual(service.returncode, 1)
            operation = b"posix_openpt"
            message = operation + b" failed: Too many open files"
            self.assertIn(b"JOURNAL[3] " + message, errors)
            self.assertEqual(errors.count(message), 2)
        finally:
            if service.poll() is None:
                service.terminate()
            service.communicate(timeout=3)
