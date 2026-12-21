"""Observe local catalog churn without claiming a tab or recording any field values."""
from collections import Counter
import json
import os
import socket
import sys
import time

from workspace_protocol import catalog_records, packet, send


def measure(seconds):
    fields = Counter()
    modes = Counter()
    counts = Counter()
    previous = None
    scope = os.environ.get('WORMINAL_SHARED_SOCKET_SCOPE', '')
    with socket.socket(socket.AF_UNIX) as observer:
        observer.connect(f'\0worminal-workspace-v2-{os.getuid()}-{scope}')
        send(observer, 19, version=2)
        end = time.monotonic() + seconds
        while (remaining := end - time.monotonic()) > 0:
            observer.settimeout(remaining)
            try:
                kind, _, data = packet(observer, version=2)
            except TimeoutError:
                break
            if kind != 7:
                continue
            rows = catalog_records(data)
            counts['catalogs'] += 1
            counts['bytes'] += len(data) + 16
            if previous is not None:
                if [r[0] for r in previous] != [r[0] for r in rows]:
                    counts['structure'] += 1
                else:
                    for old, new in zip(previous, rows):
                        for name, a, b in zip(('id', 'kind', 'url', 'mode', 'cursor', 'title', 'directory'), old, new):
                            if a != b:
                                fields[name] += 1
                                if name == 'mode':
                                    modes[hex(a ^ b)] += 1
            previous = rows
    return dict(seconds=seconds, tabs=len(previous or []), counts=counts, changes=fields, mode_xor=modes)


if __name__ == '__main__':
    print(json.dumps(measure(float(sys.argv[1]))))
