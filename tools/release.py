"""Publish the current commit as the GitHub release that `worminald update` installs."""
from pathlib import Path
import shutil
import subprocess

from tools import build, remote_install
from tools.paths import BUILD, ROOT

# Installed file names to the roles of the remote installation layout.
ROLES = {'worminald': 'daemon', 'worminal.1': 'manual', 'worminal': 'launcher', 'worminal.desktop': 'desktop',
         'worminal.svg': 'icon', build.RUST_BROWSER_MODULE: 'browser', build.RUST_FRONTEND_MODULE: 'frontend'}


def assets(directory):
    """Copy the built installation into `directory` under the asset names the updater requests."""
    directory.mkdir(parents=True, exist_ok=True)
    paths = []
    for source, destination, _ in build.installation_files('/usr/local', headless_only=False):
        if role := ROLES.get(destination.name):
            path = directory / remote_install.asset_name(role)
            if role == 'manual':
                path.write_text(Path(source).read_text().replace('VERSION', build.VERSION))
            else:
                shutil.copyfile(source, path)
            paths.append(path)
    if len(paths) != len(ROLES):
        raise RuntimeError('A release needs the complete desktop installation.')
    return paths


def publish(notes=None):
    """`notes` is a Markdown file of release notes; without one GitHub generates them from merged changes."""
    def output(*command):
        return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()

    if output('git', 'status', '--porcelain'):
        raise RuntimeError('Commit all changes before releasing.')
    build.build_targets()
    files = assets(BUILD / 'release')
    subprocess.run(['gh', 'release', 'create', 'v' + build.VERSION, '--target', output('git', 'rev-parse', 'HEAD'),
                    *(['--notes-file', str(notes)] if notes else ['--generate-notes']), *map(str, files)], cwd=ROOT, check=True)
