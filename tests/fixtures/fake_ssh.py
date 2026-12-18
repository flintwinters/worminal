"""Fake SSH for known test masters; runs the authenticated bootstrap against a private daemon."""
import os
import re
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from workspace_protocol import master_scope  # noqa: E402


def run(daemon, hosts):
    arguments = sys.argv[1:]
    batch = arguments[3] == "-oBatchMode=yes"
    endpoint = 4 if batch else 3
    if arguments[:3] != ["-T", "-C", "-oConnectTimeout=10"] or arguments[endpoint] not in hosts:
        sys.exit(64)
    master = os.environ.get("WORMINAL_TEST_REAL_MASTER")
    if master:
        # Forward to a real host; the values reach a remote shell, so accept only plain names.
        remote = os.environ.get("WORMINAL_TEST_REMOTE_DAEMON") or "worminald"
        scope = os.environ.get("WORMINAL_SHARED_SOCKET_SCOPE", "")
        if not re.fullmatch(r"[A-Za-z0-9_./-]+", remote) or not re.fullmatch(r"[A-Za-z0-9_-]+", scope):
            sys.exit(64)
        command = arguments[endpoint + 1:]
        if command[0] == "/usr/local/bin/worminald":
            command[0] = remote
        os.execv("/usr/bin/ssh", ["/usr/bin/ssh", "-T", "-C", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
                                  master, f"env WORMINAL_SHARED_SOCKET_SCOPE={scope} " + " ".join(command)])
    if batch and (gate := os.environ.get("WORMINAL_TEST_MASTER_SYNC_GATE")):
        gate = Path(gate)
        gate.with_suffix(".started").touch()
        while gate.exists():
            time.sleep(.02)
    delay = os.environ.get("WORMINAL_TEST_BRIDGE_DELAY")
    if delay and not batch:
        time.sleep(float(delay))
    # A real master is a different machine: its daemon shares neither sockets nor saved state with the
    # viewer's. Served by the viewer's own daemon, the master's shell is also listed as a local tab, the
    # window claims it, and that takes it from the bridge; the master then releases the mirrored tab
    # before its first output, so the launch's printer stream (`-o -`) loses it.
    os.environ["WORMINAL_SHARED_SOCKET_SCOPE"] = master_scope(os.environ["WORMINAL_SHARED_SOCKET_SCOPE"])
    if state := os.environ.get("XDG_STATE_HOME"):
        os.environ["XDG_STATE_HOME"] = os.path.join(state, "master-host")
    test_daemon = os.environ["WORMINAL_TEST_DAEMON"]
    from master_ssh import run as authenticated
    authenticated(test_daemon)
