"""Execute the real embedded installer against a private prefix; invoked only by the SSH fixture."""
import json
import os
import shlex
import struct
import subprocess
import sys
import time
from pathlib import Path

local = sys.argv[1] in ('-c', '/proc/self/fd/3')
if not local and (trace := os.environ.get('WORMINAL_TEST_SSH_TRACE')):
    with Path(trace).open('a') as log:
        log.write('authenticated\n')

if not local and (pid_file := os.environ.get('WORMINAL_TEST_SSH_PID')):
    Path(pid_file).write_text(str(os.getpid()))

scenario = os.environ.get('WORMINAL_TEST_INSTALL_SCENARIO', 'success')
if not local and sys.argv[-2] == 'worminald':
    daemon = Path(os.environ['WORMINAL_TEST_INSTALL_PREFIX']) / 'bin/worminald'
    if scenario == 'authentication':
        raise SystemExit(255)
    if not daemon.exists():
        raise SystemExit(127)
    if sys.argv[-1] in ('--bridge', '--bridge-existing'):
        os.execv(daemon, ['worminald', sys.argv[-1]])
    assert sys.argv[-1] == '--peer'
    if scenario == 'legacy':
        raise SystemExit(2)
    os.environ['WORMINAL_TEST_REMOTE_PEER'] = '1'
    with daemon.open('rb') as binary:
        simulated = binary.read(2) == b'#!'
    if not simulated:
        if gate := os.environ.get('WORMINAL_TEST_UPDATE_GATE'):
            gate = Path(gate)
            gate.with_suffix('.waiting').touch()
            while not gate.exists():
                time.sleep(.01)
        if not os.environ.get('WORMINAL_TEST_MASTER_REPLY'):
            os.execv(daemon, ['worminald', '--peer'])
    version = subprocess.run([daemon, '--version'], capture_output=True).stdout.split()
    greeting = b'version ' + (version[-1] if version else b'0.0.0')
    with subprocess.Popen([os.environ['WORMINAL_TEST_PREVIEW_DAEMON'], '--peer'],
                          stdout=subprocess.PIPE) as peer:
        wire, kind, tab, size = struct.unpack('!4I', peer.stdout.read(16))
        assert peer.stdout.read(size).startswith(b'version ')
        os.write(1, struct.pack('!4I', wire, kind, tab, len(greeting)) + greeting)
        if reply := os.environ.get('WORMINAL_TEST_MASTER_REPLY'):
            for _ in range(2):
                os.write(1, peer.stdout.readline())
            os.write(1, bytes.fromhex(reply))
            peer.terminate()
        else:
            while data := peer.stdout.read1(65536):
                sys.stdout.buffer.write(data)
                sys.stdout.buffer.flush()
    raise SystemExit(peer.returncode)

if scenario == 'missing-python':
    raise SystemExit(127)
if scenario in ('os', 'cpu'):
    print(json.dumps({'ready': True, 'system': 'Darwin' if scenario == 'os' else 'Linux',
                      'machine': 'wrong-cpu'}), flush=True)
    sys.stdin.buffer.read(1)
    raise SystemExit(0)
if sys.argv[1] == '/proc/self/fd/3':
    code = Path(sys.argv[1]).read_text()
else:
    arguments = ['python3', *sys.argv[1:]] if local else shlex.split(' '.join(sys.argv[-3:]))
    assert arguments[:2] == ['python3', '-c'] and len(arguments) == 3
    assert len(arguments[2]) < 128
    programs = []
    exec(arguments[2], {'exec': programs.append})
    code, = programs
namespace = {'__name__': '__main__'}
prefix, suffix = code.rsplit('exec(SOURCE)', 1)
assert not suffix.strip()
exec(prefix, namespace)
source = namespace['SOURCE']
prefix_assignment = "PREFIX = Path('/usr/local')"
assert source.count(prefix_assignment) == 1, 'fixture must replace the live installation prefix'
source = source.replace(prefix_assignment,
                        'PREFIX = Path('+repr(os.environ['WORMINAL_TEST_INSTALL_PREFIX'])+')')
if release := os.environ.get('WORMINAL_TEST_RELEASE'):
    source = source.replace("RELEASE = 'https://api.github.com/repos/flintwinters/worminal/releases/latest'",
                            'RELEASE = ' + repr(release))
source = source.replace("shutil.which('worminald') or shutil.which('worminal')", 'False')
source = source.replace('def legacy_workspace():', 'def legacy_workspace():\n    return False')
source = source.replace('def active_workspace():', 'def active_workspace():\n    return '+str(scenario == 'active'))
# The fixture target's libraries are not probed: the scenario says whether it can run graphics.
source = source.replace('def graphics_available():',
                        'def graphics_available():\n    return ' + str(os.environ.get('WORMINAL_TEST_GRAPHICS') == '1'))
if scenario == 'runtime':
    # Deterministic runtime rejection after receiving and staging the real binary.
    needle = "if result.returncode or b'Worp' not in result.stdout:"
    assert needle in source
    source = source.replace(needle, 'if True:')
if gate := os.environ.get('WORMINAL_TEST_UPDATE_GATE'):
    source = source.replace('def message(value):',
        'def message(value):\n'
        '    if value.get("installed") or value.get("current"):\n'
        '        import time\n'
        f'        gate = Path({gate!r})\n'
        '        gate.with_suffix(".waiting").touch()\n'
        '        while not gate.exists(): time.sleep(.01)')
namespace['SOURCE'] = source
exec(source, namespace)
