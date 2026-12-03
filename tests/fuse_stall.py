"""A private FUSE file system that stalls on demand, standing in for an unreachable hard NFS mount.

While frozen, every request is held unanswered, so any process touching the mount blocks uninterruptibly in the
kernel exactly as it would on a hard NFS mount whose server stopped answering. Thawing answers the held requests.
The stub speaks the kernel protocol directly over /dev/fuse (mounted by the setuid `fusermount3`), so it needs only
the standard library. Closing the device aborts the connection, which fails every waiter instead of hanging it.
"""
import errno
import os
import socket
import stat
import struct
import subprocess
import threading
from pathlib import Path

LOOKUP, FORGET, GETATTR, OPEN, READ, STATFS, RELEASE = 1, 2, 3, 14, 15, 17, 18
FLUSH, INIT, OPENDIR, READDIR, RELEASEDIR, ACCESS, INTERRUPT, BATCH_FORGET = 25, 26, 27, 28, 29, 34, 36, 42
UNANSWERED = {FORGET, INTERRUPT, BATCH_FORGET}
IN_HEADER = struct.Struct("<IIQQIIIHH")
OUT_HEADER = struct.Struct("<IiQ")
ATTR = struct.Struct("<QQQQQQIIIIIIIIII")
ROOT = 1


class Node:
    def __init__(self, mode, children=None, data=b""):
        self.mode, self.children, self.data = mode, children or {}, data


class StallingMount:
    """Mount at `path` a tree of `sub/` (holding `inner`) and the executable `sleep`, a copy of /bin/sleep."""

    def __init__(self, path):
        self.path = Path(path)
        self.nodes = {ROOT: Node(stat.S_IFDIR | 0o755, {b"sub": 2, b"sleep": 4}),
                      2: Node(stat.S_IFDIR | 0o755, {b"inner": 3}),
                      3: Node(stat.S_IFREG | 0o644),
                      4: Node(stat.S_IFREG | 0o755, data=Path("/bin/sleep").read_bytes())}
        self.thawed = threading.Event()
        self.thawed.set()
        self.held = []
        self.lock = threading.Lock()
        self.path.mkdir(parents=True, exist_ok=True)
        ours, theirs = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        with ours, theirs:
            subprocess.run(["fusermount3", "-o", "nosuid,nodev,fsname=stall,subtype=stall", "--", str(self.path)],
                           env={**os.environ, "_FUSE_COMMFD": str(theirs.fileno())}, pass_fds=(theirs.fileno(),),
                           check=True, timeout=10)
            _, fds, _, _ = socket.recv_fds(ours, 1, 1)
        self.device = fds[0]
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def freeze(self):
        self.thawed.clear()

    def thaw(self):
        with self.lock:
            self.thawed.set()
            held, self.held = self.held, []
        for request in held:
            self.answer(*request)

    def close(self):
        """Thaw, then detach the mount; held processes complete before the device closes."""
        self.thaw()
        subprocess.run(["fusermount3", "-u", "-z", "--", str(self.path)], check=False, timeout=10)
        self.thread.join(timeout=5)
        os.close(self.device)

    def serve(self):
        while True:
            try:
                request = os.read(self.device, 1 << 20)
            except OSError as error:
                if error.errno in (errno.EINTR, errno.ENOENT):
                    continue
                return  # ENODEV: unmounted.
            length, opcode, unique, node, *_ = IN_HEADER.unpack_from(request)
            item = (opcode, unique, node, request[IN_HEADER.size:length])
            with self.lock:
                if opcode != INIT and not self.thawed.is_set():
                    self.held.append(item)
                    continue
            self.answer(*item)

    def answer(self, opcode, unique, node, body):
        if opcode in UNANSWERED:
            return
        error, reply = 0, b""
        entry = self.nodes.get(node)
        if opcode == INIT:
            major, minor, readahead = struct.unpack_from("<III", body)
            reply = struct.pack("<IIIIHHIIHHI", 7, min(minor, 31), readahead, 0, 16, 12, 1 << 17, 1, 0, 0, 0)
            reply += bytes(64 - len(reply))
        elif entry is None:
            error = errno.ENOENT
        elif opcode == LOOKUP:
            child = entry.children.get(body.rstrip(b"\0"))
            if child is None:
                error = errno.ENOENT
            else:
                reply = struct.pack("<QQQQII", child, 0, 0, 0, 0, 0) + self.attr(child)
        elif opcode == GETATTR:
            reply = struct.pack("<QII", 0, 0, 0) + self.attr(node)
        elif opcode in (OPEN, OPENDIR):
            reply = struct.pack("<QII", 0, 0, 0)
        elif opcode == READ:
            _, offset, size = struct.unpack_from("<QQI", body)
            reply = entry.data[offset:offset + size]
        elif opcode == READDIR:
            _, offset, size = struct.unpack_from("<QQI", body)
            names = [(b".", node), (b"..", ROOT), *entry.children.items()]
            for index, (name, child) in enumerate(names[offset:], offset + 1):
                record = struct.pack("<QQII", child, index, len(name), self.nodes[child].mode >> 12) + name
                record += bytes(-len(record) % 8)
                if len(reply) + len(record) > size:
                    break
                reply += record
        elif opcode == STATFS:
            reply = struct.pack("<QQQQQIIII", 0, 0, 0, 0, 0, 4096, 255, 4096, 0) + bytes(24)
        elif opcode in (RELEASE, RELEASEDIR, FLUSH, ACCESS):
            pass
        else:
            error = errno.ENOSYS
        try:
            os.write(self.device, OUT_HEADER.pack(OUT_HEADER.size + len(reply), -error, unique) + reply)
        except OSError:
            pass  # The waiter was interrupted or the mount went away.

    def attr(self, node):
        entry = self.nodes[node]
        size = len(entry.data)
        return ATTR.pack(node, size, (size + 511) // 512, 0, 0, 0, 0, 0, 0, entry.mode,
                         2 if stat.S_ISDIR(entry.mode) else 1, os.getuid(), os.getgid(), 0, 4096, 0)
