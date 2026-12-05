"""Small framed workspace test client; versions stay explicit at call sites."""

import struct
import os
import select
import socket
import time
from pathlib import Path
from runtime import runtime_binary
from tools import linux




def number(value):
    return struct.pack("!I", value)


def string(value):
    encoded = value.encode()
    return number(len(encoded)) + encoded


class WorkspaceClosed(AssertionError):
    """A fixture owner closed the stream, distinct from a malformed protocol packet."""


def read_exact(connection, count):
    data = bytearray()
    while len(data) < count:
        part = connection.recv(count - len(data))
        if not part:
            raise WorkspaceClosed("workspace closed its connection")
        data.extend(part)
    return bytes(data)


def packet(connection, version=1):
    actual_version, kind, tab, length = struct.unpack("!4I", read_exact(connection, 16))
    if actual_version != version or length > 8 * 1024 * 1024:
        raise AssertionError("invalid workspace packet")
    return kind, tab, read_exact(connection, length)


def send(connection, kind, tab=0, payload=b"", version=1):
    connection.sendall(struct.pack("!4I", version, kind, tab, len(payload)) + payload)


def wait_kind(connection, wanted, wanted_tab=None, version=1):
    for _ in range(512):
        kind, tab, payload = packet(connection, version)
        if kind == wanted and (wanted_tab is None or tab == wanted_tab):
            return tab, payload
    raise AssertionError(f"workspace did not send packet {wanted}")


def catalog_records(data, version=2):
    def integer():
        nonlocal data
        value = struct.unpack("!I", data[:4])[0]
        data = data[4:]
        return value

    def text():
        nonlocal data
        length = integer()
        value, data = data[:length].decode(), data[length:]
        return value

    count = integer()
    integer()
    integer()
    result = []
    for _ in range(count):
        tab = integer()
        kind, url = (integer(), text()) if version == 2 else (0, "")
        mode, cursor, title, directory = integer(), integer(), text(), text()
        for _ in range(integer()):
            text()
        result.append((tab, kind, url, mode, cursor, title, directory))
    if data:
        raise AssertionError("extra catalog data")
    return result


def service_pid(connection, version=2):
    # An inherited listening socket retains its creator's SO_PEERCRED PID.
    # Ask the accepting daemon instead of mistaking that stale PID for its owner.
    send(connection, 30, version=version)
    return struct.unpack("!I", wait_kind(connection, 30, version=version)[1])[0]


def master_scope(scope):
    """The socket scope of the private daemon a fixture's fake SSH master runs, apart from the viewer's own."""
    return f'{scope}-master'


def scoped_service_pid(scope, version=2):
    """The pid of the daemon serving `scope`, or None when no daemon listens there."""
    endpoint = 'worminal-workspace-v2' if version == 2 else 'worminal-workspace'
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(5)
        try:
            peer.connect(f'\0{endpoint}-{os.getuid()}-{scope}')
        except ConnectionRefusedError:
            return None
        return service_pid(peer, version)


def stop_workspace(env, version=2, timeout=5):
    """Stop only an explicitly scoped fixture and wait until its current owner releases mapped files."""
    scope = env.get('WORMINAL_SHARED_SOCKET_SCOPE')
    if not scope:
        raise ValueError('Fixture cleanup requires an explicit workspace scope')
    if version not in (1, 2):
        raise ValueError('Unknown fixture workspace protocol')
    endpoint = 'worminal-workspace-v2' if version == 2 else 'worminal-workspace'
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f'Private workspace {scope} did not stop')
        try:
            with socket.socket(socket.AF_UNIX) as peer:
                peer.settimeout(remaining)
                try:
                    peer.connect(f'\0{endpoint}-{os.getuid()}-{scope}')
                except ConnectionRefusedError:
                    return  # Most display-only fixtures never start a workspace.
                # Ask the accepting owner: SO_PEERCRED can name a retired listener creator after an upgrade.
                pid = service_pid(peer, version)
                identity = linux.pidfd_open(pid)
                try:
                    try:
                        send(peer, 13, version=version)
                    except (BrokenPipeError, ConnectionResetError):
                        pass  # Another fixture cleanup may already be stopping this pinned owner.
                    if not select.select([identity], [], [], max(0, deadline - time.monotonic()))[0]:
                        raise TimeoutError(f'Private workspace {scope} owner {pid} did not stop')
                    return
                finally:
                    os.close(identity)
        except (WorkspaceClosed, BrokenPipeError, ConnectionResetError, ProcessLookupError):
            # An owner may exit between connect, SERVICE_INFO and pidfd_open. Retry only the
            # scoped endpoint; a refused connection confirms it is gone. Invalid packets still fail.
            time.sleep(min(.01, max(0, deadline - time.monotonic())))


class TextReplica:
    """Text-only response oracle for traffic/latency probes, including negotiated deltas.

    This deliberately ignores styles; actual Rust viewport tests validate complete cells.
    """
    def __init__(self, columns=120, rows=40):
        self.lines = [' ' * columns for _ in range(rows)]
        self.pending = None

    def apply(self, kind, payload):
        if kind == 8:
            columns, rows = struct.unpack_from('!2I', payload)
            self.pending = [(self.lines[y] if y < len(self.lines) else '').ljust(columns)[:columns]
                            for y in range(rows)]
        elif kind in (9, 32):
            row = struct.unpack_from('!I', payload)[0]
            column, offset = (struct.unpack_from('!I', payload, 4)[0], 8) if kind == 32 else (0, 4)
            text = ''.join(chr(struct.unpack_from('!I', payload, at)[0])
                           for at in range(offset, len(payload), 16))
            before = self.pending[row]
            self.pending[row] = before[:column] + text + before[column + len(text):]
        elif kind == 29:
            source, destination, count = struct.unpack('!3I', payload)
            self.pending[destination:destination + count] = self.pending[source:source + count]
        elif kind == 10:
            self.lines = self.pending
            self.pending = None
            return True
        return False
