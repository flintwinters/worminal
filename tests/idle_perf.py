"""Measure private X11 workspace resources, including its daemon and children."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from perf_metrics import descendants, memory, workspace_processes
from preview import profile, service
from runtime import CHECKS, runtime_binary
from x11 import isolated_display


def sample(pids):
    result = {}
    for pid in sorted(pids):
        try:
            proc = Path('/proc') / str(pid)
            fields = (proc / 'stat').read_text().rsplit(')', 1)[1].split()
            status = dict(line.split(':', 1) for line in (proc / 'status').read_text().splitlines())
            result[pid] = {'name': (proc / 'comm').read_text().strip(), 'start': int(fields[19]),
                           'cpu_ticks': int(fields[11]) + int(fields[12]),
                           'voluntary': int(status['voluntary_ctxt_switches']),
                           'involuntary': int(status['nonvoluntary_ctxt_switches'])}
        except (FileNotFoundError, ProcessLookupError):
            continue
    return result


ACTIVITY = r"""
import os, time
columns, rows = os.get_terminal_size()
for y in range(1, rows + 1):
    print(f'\033[{y};1H' + 'dense text ' * ((columns - 1) // 11), end='')
i = 0
while True:
    print(f'\033]2;sample {i}\007\033[1;1H{i}\033[{rows};1H{i}', end='', flush=True)
    i += 1
    time.sleep(.05)
"""


TITLES = r"""
import time
i = 0
while True:
    print(f'\033]2;sample {i}\007', end='', flush=True)
    i += 1
    time.sleep(1/30)
"""


def title_counter(env, window):
    title = subprocess.check_output(['xdotool', 'getwindowname', window], env=env, text=True, timeout=3)
    match = re.fullmatch(r'sample (\d+)', title.strip())
    if not match:
        raise RuntimeError('The private terminal did not display its changing title')
    return int(match[1])


def trial(count, seconds, shell, activity, titles):
    with isolated_display() as display, profile(display) as env:
        env['XDG_CONFIG_HOME'] = str(Path(env['XDG_STATE_HOME']).parent / 'config')
        with service(env):
            daemon = str(runtime_binary('worminald'))
            command = ['/bin/sh', '-i'] if shell else ['/bin/cat']
            for _ in range(count - 1):
                subprocess.run([daemon, 'api', 'open', '--', *command], env=env, check=True,
                               stdout=subprocess.DEVNULL, timeout=10)
            if titles:
                command = [sys.executable, '-c', TITLES]
            elif activity:
                command = [sys.executable, '-c', ACTIVITY]
            log_path = CHECKS / 'idle-perf-frontend.log'
            with log_path.open('ab') as log:
                gui = subprocess.Popen([str(runtime_binary('worminal-rust')), '-T', 'Worminal idle measurement',
                                        '-e', *command], env=env, stdout=log, stderr=log)
                try:
                    deadline = time.monotonic() + 15
                    while time.monotonic() < deadline:
                        if gui.poll() is not None:
                            raise RuntimeError(f'Frontend exited; see {log_path}')
                        found = subprocess.run(['xdotool', 'search', '--onlyvisible', '--pid', str(gui.pid)],
                                               env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
                        if found.returncode == 0:
                            break
                        time.sleep(.05)
                    else:
                        raise RuntimeError(f'Frontend did not map; see {log_path}')
                    time.sleep(2)
                    pids = workspace_processes(env) | descendants(gui.pid)
                    before_memory = memory(pids)
                    window = found.stdout.splitlines()[0]
                    initial_title = title_counter(env, window) if titles else None
                    before = sample(pids)
                    start = time.monotonic()
                    time.sleep(seconds)
                    elapsed = time.monotonic() - start
                    after_pids = workspace_processes(env) | descendants(gui.pid)
                    after = sample(after_pids)
                    progress = {}
                    if titles:
                        steps = title_counter(env, window) - initial_title
                        if steps <= 0:
                            raise RuntimeError('The visible terminal title stopped advancing')
                        progress['title_sequence_delta'] = steps
                    processes = []
                    for pid in sorted(before.keys() & after.keys()):
                        a, b = before[pid], after[pid]
                        if a['start'] != b['start']:
                            continue
                        processes.append({'pid': pid, 'name': b['name'],
                                          'cpu_percent': 100 * (b['cpu_ticks'] - a['cpu_ticks'])
                                          / os.sysconf('SC_CLK_TCK') / elapsed,
                                          'voluntary_switches': b['voluntary'] - a['voluntary'],
                                          'involuntary_switches': b['involuntary'] - a['involuntary']})
                    return {**progress, 'tabs': count, 'elapsed_seconds': elapsed, 'processes': processes,
                            'memory_before': before_memory, 'memory_after': memory(after_pids),
                            'processes_started_or_exited': sorted(before.keys() ^ after.keys())}
                finally:
                    gui.terminate()
                    try:
                        gui.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        gui.kill()
                        gui.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--label', required=True)
    parser.add_argument('--seconds', type=float, default=10)
    parser.add_argument('--tabs', type=int, action='append', required=True)
    parser.add_argument('--shell', action='store_true')
    parser.add_argument('--activity', action='store_true')
    parser.add_argument('--titles', action='store_true')
    args = parser.parse_args()
    if args.activity and args.titles:
        parser.error('Choose one workload')
    if not re.fullmatch(r'[A-Za-z0-9_-]+', args.label) or args.seconds < 1 or min(args.tabs) < 1:
        parser.error('Label must be alphanumeric, underscore or hyphen; seconds and tab counts must be positive')
    report = {'titles': args.titles, 'activity': args.activity,
              'scope': 'Private Xvfb; local terminals; no browser or SSH. CPU is process-wide; '
                       'context switches are main-thread counters. RSS/PSS are snapshots, not peaks.',
              'terminal_command': ['/bin/sh', '-i'] if args.shell else ['/bin/cat'],
              'clock_ticks_per_second': os.sysconf('SC_CLK_TCK'),
              'trials': [trial(count, args.seconds, args.shell, args.activity, args.titles) for count in args.tabs]}
    path = CHECKS / f'idle-perf-{args.label}.json'
    path.write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps({'report': str(path), **report}, indent=2))


if __name__ == '__main__':
    main()
