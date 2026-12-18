"""Run the real authenticated view bootstrap against the current private test daemon."""
import os
import shlex
import subprocess
import sys


def run(daemon):
    offset = 6 if sys.argv[4] == '-oBatchMode=yes' else 5
    arguments = shlex.split(' '.join(sys.argv[offset:]))
    if arguments[0] == '/usr/local/bin/worminald':
        os.execv(daemon, [daemon, *arguments[1:]])
    assert arguments[:2] == ['python3', '-c'], arguments[:2]
    prefix, suffix = arguments[2].split('exec(SOURCE)', 1)
    namespace = {'__name__': '__main__'}
    exec(prefix, namespace)
    source = namespace['SOURCE']
    version = subprocess.check_output([daemon, '--version'], text=True).strip()
    source = source.replace('def installed_version(layout):',
                            f'def installed_version(layout):\n    return {version!r}')
    # Equal versions never publish. Only config exchange and bridge execute the private daemon.
    suffix = suffix.replace("str(PREFIX/'bin/worminald')", repr(str(daemon)))
    namespace['SOURCE'] = source
    exec('exec(SOURCE)' + suffix, namespace)
