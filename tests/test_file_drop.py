"""Native file and link drags on a private display."""
from contextlib import ExitStack
from pathlib import Path
import json
import os
import select
import shlex
import subprocess
import tempfile
import time
import unittest

from runtime import ROOT, CHECKS, runtime_binary, window, stop_application, size_window
from test_keys import READY_CURSOR, READY_SEQUENCE, read_bytes, wait_selected_tab
from test_window_activation import wait_for
from test_window_state import private_bus
from tools import muffin
from preview import service
from x11 import isolated_display


def quoted_path(path):
    return "'" + str(path).replace("'", "'\\''") + "'"


class FileDropTest(unittest.TestCase):
    def test_sidebar_and_terminal_links_survive_drag_hover_switch(self):
        with (isolated_display() as env, tempfile.TemporaryDirectory(prefix='drag-links-', dir=CHECKS) as directory,
              ExitStack() as cleanup):
            base = Path(directory)
            config = base / 'config/worminal'
            config.mkdir(parents=True)
            (config / 'worminal.yaml').write_text('worminal: {file_sidebar: true}\n')
            url = 'https://example.invalid/a?x=1&y=2'
            (config / 'bookmarks.yaml').write_text(f'bookmarks:\n  - url: "{url}"\n')
            work = base / 'source'
            work.mkdir()
            file = work / "a file's name"
            file.touch()
            (work / 'manage.py').write_text('@app.command()\ndef check(): pass\n')
            opened = base / 'opened'
            opener = base / 'xdg-open'
            opener.write_text('#!/bin/sh\ntouch ' + shlex.quote(str(opened)) + '\n')
            opener.chmod(0o755)
            env.update(GDK_BACKEND='x11', XDG_CONFIG_HOME=str(base / 'config'), XDG_STATE_HOME=str(base / 'state'),
                       PATH=str(base) + os.pathsep + env['PATH'])
            cleanup.enter_context(service(env))
            line = f'{url}  "./{file.name}"'
            script = f'yes {shlex.quote(line)} | head -100; exec sleep 90'
            app = subprocess.Popen([str(runtime_binary('worminal-rust')), '-T', 'Source',
                                    '-e', '/bin/sh', '-c', script], env=env, cwd=work,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            cleanup.callback(stop_application, app)
            wid = window(env, app)
            xdo = lambda *args: subprocess.run(['xdotool', *args], env=env, check=True)
            api = lambda *args: subprocess.check_output([str(runtime_binary('worminald')), 'api', *args], env=env)
            xdo('windowfocus', '--sync', wid, 'windowmove', wid, '0', '0')
            size_window(env, wid, 900, 500)
            sink = base / 'received'
            api('open', '--cwd', str(base), '--title', 'Destination', '--', '/bin/sh', '-c',
                f'stty raw -echo; exec cat > {shlex.quote(str(sink))}')
            wait_for(sink.exists, 'destination terminal did not start')
            layout = lambda: next((base / 'state/worminal').glob('layout-v*.json'), None)
            wait_for(layout, 'sidebar layout was not saved')
            edge = json.loads(layout().read_text())['windows'][0]['sidebar']['width']
            cell = round(edge / 20)
            expected = bytearray()

            def drag(x, y, text, *, cancel=False):
                xdo('mousemove', '--window', wid, str(x), str(y), 'mousedown', '1')
                try:
                    for px, py in [(x + 20, y), (edge + 35, 90), (edge + 12 * cell, 9)]:
                        xdo('mousemove', '--window', wid, str(px), str(py))
                        time.sleep(.08)
                    if cancel:
                        xdo('mousemove', '--window', wid, '550', '240')
                        time.sleep(.6)
                        xdo('key', 'Escape')
                        wait_selected_tab(env, wid, 'Source')
                        return
                    wait_selected_tab(env, wid, 'Destination')
                    xdo('mousemove', '--window', wid, '550', '240')
                    time.sleep(.15)
                finally:
                    xdo('mouseup', '1')
                previous = len(expected)
                expected.extend(text.encode())
                wait_for(lambda: len(sink.read_bytes()) > previous, f'drag did not paste {text!r}')
                self.assertEqual(sink.read_bytes(), expected)
                self.assertFalse(opened.exists(), 'drag activated the link')

            xdo('key', '--clearmodifiers', 'alt+1')
            wait_selected_tab(env, wid, 'Source')
            time.sleep(.2)
            drag(35, 37 + 2 * cell, '', cancel=True)
            self.assertEqual(sink.read_bytes(), b'')
            for x, y, text in [(35, 37 + 2 * cell, quoted_path(file)),
                               (35, 490, './manage.py check'), (edge + 65, 200, shlex.quote(url)),
                               (edge + (len(url) + 10) * cell, 200, quoted_path(file))]:
                xdo('key', '--clearmodifiers', 'alt+1')
                wait_selected_tab(env, wid, 'Source')
                time.sleep(.2)
                drag(x, y, text)
            xdo('key', '--clearmodifiers', 'alt+1')
            wait_selected_tab(env, wid, 'Source')
            xdo('key', '--clearmodifiers', 'ctrl+shift+b')
            time.sleep(.2)
            drag(35, 4 * cell + 9, shlex.quote(url))
            self.assertEqual(len(json.loads(api('list'))['tabs']), 2)

    def test_external_file_drop_pastes_paths_and_focuses_terminal(self):
        self.assertTrue(muffin.available(), 'prepare the private window manager with manage.py setup')
        for bracketed in (False, True):
            with (self.subTest(bracketed=bracketed), isolated_display() as env,
                  tempfile.TemporaryDirectory(prefix='file-drop-', dir=CHECKS) as directory, ExitStack() as cleanup):
                env = cleanup.enter_context(private_bus(env))
                env.update(GDK_BACKEND='x11', GSETTINGS_BACKEND='memory', GIO_USE_VFS='local')
                env.pop('WAYLAND_DISPLAY', None)
                log = cleanup.enter_context((CHECKS / 'file-drop-manager.log').open('wb'))
                manager = subprocess.Popen(muffin.command(env), env=env, stdout=log, stderr=log)
                cleanup.callback(stop_application, manager)
                wait_for(lambda: b'window id #' in subprocess.check_output(
                    ['xprop', '-root', '_NET_SUPPORTING_WM_CHECK'], env=env), 'window manager startup')
                title = 'External file drop terminal'
                mode = b'\033[?2004h' if bracketed else b'\033[?2004l'
                mode += READY_SEQUENCE.encode()
                escaped = ''.join(f'\\{byte:03o}' for byte in mode)
                app = subprocess.Popen([str(runtime_binary('worminal-rust')), '-T', title, '-o', '-',
                                        '-e', '/bin/sh', '-c',
                                        f"stty raw -echo; printf '{escaped}R'; exec cat"],
                                       env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                cleanup.callback(stop_application, app)
                target = window(env, app)
                wait_selected_tab(env, target, title, cursor=READY_CURSOR)
                self.assertEqual(read_bytes(app.stdout, len(mode) + 1), mode + b'R')
                paths = [Path(directory) / 'file with spaces', Path(directory) / "quote'$file"]
                for path in paths:
                    path.touch()
                links = ['https://example.invalid/?x=1&y=2', 'custom:somewhere']
                text = 'selected café & $value'
                for label, uris, paste in [
                    ('files', [path.as_uri() for path in paths], ' '.join(map(quoted_path, paths))),
                    ('link titles', links, ' '.join(map(quoted_path, links))),
                    (text, [], text),
                ]:
                    with self.subTest(source=label):
                        source = subprocess.Popen(['/usr/bin/python3', str(ROOT / 'tests/file_drag_source.py'),
                                                   label, *uris], env=env,
                                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                        cleanup.callback(stop_application, source)
                        origin = window(env, source)
                        xdo = lambda *args: subprocess.run(['xdotool', *args], env=env, check=True)
                        xdo('windowmove', target, '300', '100')
                        xdo('windowmove', origin, '0', '0')
                        xdo('windowfocus', '--sync', origin)
                        time.sleep(.2)
                        xdo('mousemove', '--window', origin, '50', '50', 'mousedown', '1')
                        for x in range(60, 451, 30):
                            xdo('mousemove', str(x), '210')
                            time.sleep(.03)
                        time.sleep(.2)
                        xdo('mouseup', '1')
                        expected = paste.encode()
                        if bracketed:
                            expected = b'\033[200~' + expected + b'\033[201~'
                        actual = read_bytes(app.stdout, len(expected))
                        self.assertEqual(actual, expected)
                        wait_for(lambda: subprocess.check_output(
                            ['xdotool', 'getactivewindow'], env=env, text=True).strip() == target, 'drop window focus')
                        xdo('key', 'x')
                        self.assertEqual(read_bytes(app.stdout, 1), b'x')
                        source.terminate()
                        source.communicate(timeout=5)
                        self.assertFalse(select.select([app.stdout], [], [], .1)[0], 'drop submitted extra input')
