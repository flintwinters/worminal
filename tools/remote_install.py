"""Native install-on-remote bootstrap. Embedded in worminald; uses only Python's standard library."""
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from ctypes.util import find_library

PREFIX = Path('/usr/local')
# `worminald update` source; `manage.py release` publishes the assets under these names.
RELEASE = 'https://api.github.com/repos/flintwinters/worminal/releases/latest'
LIMIT = 64 * 1024 * 1024
HEADER_LIMIT = 16384
# Members of the root group can already administer the host, so its group write does not widen trust.
# Distributions ship such directories: Ubuntu's /usr/local/share/man/man1 is root:root 0775.
TRUSTED_GROUP = 0


def message(value):
    print(json.dumps(value), flush=True)


def header(stream):
    line = stream.readline(HEADER_LIMIT + 1)
    if len(line) > HEADER_LIMIT or not line.endswith(b'\n'):
        raise ValueError('Invalid or incomplete installation header.')
    value = json.loads(line)
    if not isinstance(value, dict):
        raise ValueError('Invalid installation header.')
    return value


def exact(stream, size):
    remaining = size
    while remaining:
        data = stream.read(min(65536, remaining))
        if not data:
            raise ValueError('Transfer interrupted; no complete installation was published.')
        remaining -= len(data)
        yield data


def graphics_available():
    """True when the target carries the runtime libraries the graphical `worminal` command needs."""
    return all(find_library(name) for name in ('gtk-3', 'webkit2gtk-4.1', 'pangocairo-1.0'))


def widen(layout, value):
    """Add the optional desktop files when the controller sent them; the daemon and manual are always required."""
    desktop = layout.get('desktop', [])
    records = value.get('files')
    if desktop and isinstance(records, list) and len(records) == len(layout['files']) + len(desktop):
        return {**layout, 'files': layout['files'] + desktop}
    return layout


def desktop_runs(paths, layout, directory):
    """The staged launcher runs here, with its modules where it looks for them (`../lib/worminal`).

    Even `--version` enters the native layer, which loads the frontend module, so the launcher alone cannot pass.
    """
    root = Path(directory) / 'probe'
    for item, path in zip(layout['desktop'], paths):
        if item['role'] in ('launcher', 'frontend', 'browser'):
            target = root / item['path']
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, target)
    try:
        return subprocess.run([str(root / 'bin/worminal'), '--version'], capture_output=True,
                              timeout=10).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def destinations(layout):
    bases = {'prefix': PREFIX, 'man': PREFIX / layout['man_dir']}
    return [(item, bases[item['base']] / item['path']) for item in layout['files']]


def active_workspace():
    # Detect both service generations without sending commands or starting a daemon.
    prefixes = (f'@worminal-workspace-{os.getuid()}-', f'@worminal-workspace-v2-{os.getuid()}-')
    for line in Path('/proc/net/unix').read_text().splitlines():
        for prefix in prefixes:
            if prefix in line:
                return True
    return False


def refuse_existing(layout):
    if shutil.which('worminald') or shutil.which('worminal'):
        raise ValueError('Worminal is already installed; use its explicit upgrade workflow. Nothing was replaced.')
    if any(os.path.lexists(path) for _, path in destinations(layout)):
        raise ValueError('An installation destination already exists. Nothing was replaced.')
    if active_workspace():
        raise ValueError('An existing Worminal workspace is active. Nothing was replaced or stopped.')


def legacy_workspace():
    # A v1 workspace must never be disturbed; its prefix lacks the v2 marker.
    prefix = f'@worminal-workspace-{os.getuid()}-'
    return any(prefix in line for line in Path('/proc/net/unix').read_text().splitlines())


def installed_version(layout):
    """Version reported by the managed daemon; None when it predates `--version` or cannot run."""
    daemon = next(path for item, path in destinations(layout) if item['role'] == 'daemon')
    if not stat.S_ISREG(os.lstat(daemon).st_mode):
        raise ValueError('The installed daemon is not a regular file; nothing was replaced.')
    try:
        result = subprocess.run([str(daemon), '--version'], capture_output=True, text=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return result.stdout.strip() if result.returncode == 0 and result.stdout.strip() else None


def payload(layout, stream, value=None):
    value = value or header(stream)
    records = value.get('files')
    if not isinstance(records, list) or len(records) != len(layout['files']):
        raise ValueError('Incomplete installation payload.')
    for expected, record in zip(layout['files'], records):
        if record.get('role') != expected['role'] or type(record.get('size')) is not int:
            raise ValueError('Invalid installation payload record.')
        if not 0 < record['size'] <= LIMIT:
            raise ValueError('Installation payload exceeds the size limit.')
    return records


def writable_by_others(info):
    return (info.st_uid != os.geteuid() or info.st_mode & 0o002
            or (info.st_mode & 0o020 and info.st_gid != TRUSTED_GROUP))


def private_parent(path):
    # PREFIX is fixed, not supplied by the remote request. Walk its descendants with
    # directory descriptors so privileged publication cannot follow user-created symlinks.
    try:
        os.mkdir(PREFIX, 0o755)
    except FileExistsError:
        pass
    fd = os.open(PREFIX, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if writable_by_others(info):
            raise ValueError('Installation prefix is writable by another user; refusing publication.')
        for component in path.parent.relative_to(PREFIX).parts:
            try:
                os.mkdir(component, 0o755, dir_fd=fd)
            except FileExistsError:
                pass
            next_fd = os.open(component, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            os.close(fd)
            fd = next_fd
            info = os.fstat(fd)
            if writable_by_others(info):
                raise ValueError('Installation directory is writable by another user; refusing publication.')
        return fd
    except BaseException:
        os.close(fd)
        raise


def publish(layout, stream, replace=False):
    records = payload(layout, stream)
    staged, published = [], []
    try:
        # Preflight every destination before writing or publishing any payload file.
        parents = []
        try:
            for item, path in destinations(layout):
                fd = private_parent(path)
                parents.append((item, path, fd))
                try:
                    info = os.stat(path.name, dir_fd=fd, follow_symlinks=False)
                except FileNotFoundError:
                    if replace and item['role'] == 'daemon':
                        raise ValueError('Worminal is not installed here. Nothing was replaced.')
                    continue
                if replace and stat.S_ISREG(info.st_mode):
                    continue
                raise ValueError('Installation destination appeared concurrently. Nothing was replaced.')
            for record, (item, path, fd) in zip(records, parents):
                name = '.worminal-install-' + os.urandom(12).hex()
                handle = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                                 0o600, dir_fd=fd)
                staged.append((fd, name))
                digest = hashlib.sha256()
                with os.fdopen(handle, 'wb') as output:
                    for data in exact(stream, record['size']):
                        digest.update(data)
                        output.write(data)
                    output.flush()
                    os.fchmod(output.fileno(), item['mode'])
                    os.fsync(output.fileno())
                if digest.hexdigest() != record['sha256']:
                    raise ValueError('Payload checksum changed; no installation was published.')
            if replace:
                # rename swaps the inode atomically, so the running daemon keeps its mapped code and its
                # executable watch hands live shells to the new file. The daemon goes last: an interruption
                # can leave a newer manual, never a half-written daemon. Layout order already puts modules
                # before the launcher that loads them, so a promoted desktop never exposes a launcher without them.
                swaps = list(zip(staged, parents))
                for (fd, name), (_, path, _) in sorted(swaps, key=lambda swap: swap[1][0]['role'] == 'daemon'):
                    os.rename(name, path.name, src_dir_fd=fd, dst_dir_fd=fd)
                    os.fsync(fd)
            else:
                for (fd, name), (_, path, _) in zip(staged, parents):
                    # link is atomic and refuses replacement, including a concurrent symlink.
                    os.link(name, path.name, src_dir_fd=fd, dst_dir_fd=fd, follow_symlinks=False)
                    published.append((fd, path.name, os.stat(name, dir_fd=fd, follow_symlinks=False).st_ino))
                    os.fsync(fd)
        finally:
            for fd, name in staged:
                try:
                    os.unlink(name, dir_fd=fd)
                except FileNotFoundError:
                    pass
            if sys.exc_info()[0]:
                for fd, name, inode in published:
                    try:
                        if os.stat(name, dir_fd=fd, follow_symlinks=False).st_ino == inode:
                            os.unlink(name, dir_fd=fd)
                    except FileNotFoundError:
                        pass
            for _, _, fd in parents:
                os.close(fd)
    except BaseException:
        raise


PYTHON_LOADER = 'import json,sys;exec(json.loads(sys.stdin.buffer.readline()))'


def program_frame(code):
    return (json.dumps(code) + '\n').encode()


def require_publisher():
    if os.geteuid() != 0:
        # stdin carries this protocol and stays open while the controller awaits our answer. A sudo that relays
        # stdin through a pty, or an authentication module that waits, must not hold the connection forever.
        try:
            denied = subprocess.run(['sudo', '-n', 'true'], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, timeout=30).returncode
        except subprocess.TimeoutExpired:
            denied = True
        if denied:
            raise ValueError('Non-interactive sudo is required on the target; nothing was installed.')


def publisher_command():
    command = [sys.executable, '-c', PYTHON_LOADER, '--publish']
    return command if os.geteuid() == 0 else ['sudo', '-n', *command]


def send(layout):
    """Stream the installed files to an out-of-date peer that asked for them (the pull direction)."""
    files = []
    try:
        for item, path in destinations(layout):
            handle = open(path, 'rb')
            files.append((item['role'], handle, os.fstat(handle.fileno()).st_size))
        message({'files': [{'role': role, 'size': size} for role, _, size in files]})
        for _, handle, size in files:
            for data in exact(handle, size):
                sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
    finally:
        for _, handle, _ in files:
            handle.close()
    return {'ok': True, 'sent': True}


def bootstrap(layout, source, replace=False):
    ready = {'ready': True, 'system': platform.system(), 'machine': platform.machine(),
             # The controller sends the graphical command only to a target that can run it and lacks it.
             'graphics': graphics_available(), 'desktop': os.path.lexists(PREFIX / 'bin/worminal')}
    first = None
    if replace:
        ready['version'] = installed_version(layout)
    message(ready)
    if replace:
        # The controller compares versions: cancel (same), send (this node is newer) or files (older).
        first = header(sys.stdin.buffer)
        if first.get('cancel'):
            return {'ok': True, 'installed': False, 'current': True}
        if first.get('send'):
            return send(layout)
        if legacy_workspace():
            raise ValueError('A v1 Worminal workspace is active; it is never upgraded implicitly. Nothing was replaced.')
    first = first or header(sys.stdin.buffer)
    return stage(layout, source, sys.stdin.buffer, first, replace, lambda: message({'accept': True}))


def stage(layout, source, stream, first, replace, accept=lambda: None):
    """Stage the offered payload privately, prove it runs here, then publish it with privilege."""
    base, layout = layout, widen(layout, first)
    records = payload(layout, stream, first)
    if not replace:
        refuse_existing(layout)
    require_publisher()
    accept()
    cache = Path(os.environ.get('XDG_CACHE_HOME', Path.home() / '.cache')) / 'worminal'
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='install-', dir=cache) as directory:
        paths = []
        for record in records:
            path = Path(directory) / record['role']
            digest = hashlib.sha256()
            with path.open('xb') as output:
                for data in exact(stream, record['size']):
                    digest.update(data)
                    output.write(data)
            path.chmod(0o700 if record['role'] in ('daemon', 'launcher') else 0o600)
            record['sha256'] = digest.hexdigest()
            paths.append(path)
        candidate = paths[[item['role'] for item in layout['files']].index('daemon')]
        try:
            result = subprocess.run([str(candidate), 'api', 'help'], capture_output=True, timeout=10)
        except (OSError, subprocess.TimeoutExpired) as error:
            raise ValueError('The staged daemon cannot run here (runtime/libc incompatibility). '
                             'Nothing was installed.') from error
        if result.returncode or b'Worp' not in result.stdout:
            raise ValueError('The staged daemon cannot run here (runtime/libc incompatibility). Nothing was installed.')
        if layout is not base and not desktop_runs(paths[len(base['files']):], layout, directory):
            # A half-present graphics stack must not cost the node its daemon: install the required files only.
            layout, records, paths = base, records[:len(base['files'])], paths[:len(base['files'])]
        if not replace:
            refuse_existing(layout)
        # The privileged publisher consumes bytes from stdin, never user-controlled source paths.
        process = subprocess.Popen(publisher_command(), stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            try:
                mode = 'upgrade' if replace else 'install'
                process.stdin.write(program_frame(f'LAYOUT={layout!r}\nMODE={mode!r}\nSOURCE={source!r}\nexec(SOURCE)'))
                process.stdin.write((json.dumps({'files': records})+'\n').encode())
                for path in paths:
                    with path.open('rb') as input_file:
                        shutil.copyfileobj(input_file, process.stdin, 65536)
                process.stdin.close()
            except BrokenPipeError:
                # The publisher refused before consuming the payload; its reply below says why.
                pass
            output = process.stdout.read(HEADER_LIMIT + 1)
            failed = process.wait(timeout=30)
            try:
                result = json.loads(output)
            except ValueError:
                result = {}
            if failed or not result.get('ok'):
                # The publisher's own refusal is the actionable reason; keep it.
                raise ValueError(result.get('error') or
                                 'Privileged publication failed; existing destinations were not replaced.')
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
    return {'ok': True, 'installed': True, 'upgraded': replace, 'started': False, 'prefix': str(PREFIX),
            'desktop': layout is not base,
            'files': [{'role': row['role'], 'sha256': row['sha256']} for row in records]}


def asset_name(role):
    return f'worminal-{platform.machine()}-{role}'


def fetch(url):
    # GitHub rejects requests without a User-Agent.
    request = urllib.request.Request(url, headers={'User-Agent': 'worminal'})
    return urllib.request.urlopen(request, timeout=60)


def release_number(text):
    try:
        parts = tuple(int(part) for part in text.split()[-1].lstrip('v').split('.'))
    except (ValueError, IndexError):
        parts = ()
    if len(parts) != 3:
        raise ValueError('Unrecognized version; nothing was replaced.')
    return parts


def download(asset, output):
    """Append one release asset to `output`, refusing bytes GitHub's recorded digest does not cover."""
    size, digest = asset.get('size'), hashlib.sha256()
    if type(size) is not int or not 0 < size <= LIMIT:
        raise ValueError('Release asset exceeds the size limit.')
    with fetch(asset['browser_download_url']) as response:
        for data in exact(response, size):
            digest.update(data)
            output.write(data)
    if asset.get('digest') != 'sha256:' + digest.hexdigest():
        raise ValueError(f"Release asset {asset['name']} does not match its checksum; nothing was installed.")


def update(layout, source):
    """Replace this installation with the latest published release when that is newer."""
    if not os.path.lexists(destinations(layout)[0][1]):
        raise ValueError(f'Worminal is not installed in {PREFIX}. Nothing was replaced.')
    if legacy_workspace():
        raise ValueError('A v1 Worminal workspace is active; it is never upgraded implicitly. Nothing was replaced.')
    version = installed_version(layout)
    try:
        with fetch(RELEASE) as response:
            release = json.load(response)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            raise ValueError('No release has been published yet.') from error
        raise ValueError(f'GitHub refused the release query (HTTP {error.code}).') from error
    except (urllib.error.URLError, TimeoutError) as error:
        raise ValueError('Cannot reach GitHub; nothing was replaced.') from error
    latest = release['tag_name']
    result = {'ok': True, 'installed': False, 'current': True, 'version': version, 'latest': latest}
    if version and release_number(latest) <= release_number(version):
        return result
    wanted = layout['files'] + (layout.get('desktop', []) if graphics_available() else [])
    assets = {asset['name']: asset for asset in release.get('assets', [])}
    if missing := [asset_name(item['role']) for item in wanted if asset_name(item['role']) not in assets]:
        raise ValueError(f'Release {latest} lacks {", ".join(missing)}; nothing was replaced.')
    # sudo may ask on the terminal; the privileged publisher itself never prompts.
    if os.geteuid() != 0 and sys.stdin.isatty():
        subprocess.run(['sudo', '-v'], stdout=sys.stderr)
    with tempfile.TemporaryFile() as payload_file:
        records = []
        for item in wanted:
            asset = assets[asset_name(item['role'])]
            download(asset, payload_file)
            records.append({'role': item['role'], 'size': asset['size']})
        payload_file.seek(0)
        result = stage(layout, source, payload_file, {'files': records}, True)
    return {**result, 'previous': version, 'latest': latest}


def main(layout, source):
    try:
        mode = globals().get('MODE', 'install')
        replace = mode == 'upgrade'
        if sys.argv[-1] == '--publish':
            publish(layout, sys.stdin.buffer, replace)
            message({'ok': True})
        elif mode == 'update':
            message(update(layout, source))
        else:
            message(bootstrap(layout, source, replace))
    except Exception as error:
        # No tracebacks, credential files, environment dumps or subprocess output in responses.
        detail = str(error) if isinstance(error, ValueError) else f'Installation failed ({type(error).__name__}).'
        message({'ok': False, 'error': detail})
        raise SystemExit(1)


if __name__ == '__main__':
    main(LAYOUT, SOURCE)
