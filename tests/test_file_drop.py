"""Drag files from another GUI process into the actual terminal on a private display."""
from contextlib import ExitStack
from pathlib import Path
import select
import subprocess
import tempfile
import time
import unittest

from runtime import ROOT, CHECKS, runtime_binary, window, stop_application
from test_keys import READY_CURSOR, READY_SEQUENCE, read_bytes, wait_selected_tab
from test_window_activation import wait_for
from test_window_state import private_bus
from tools import muffin
from x11 import isolated_display


class FileDropTest(unittest.TestCase):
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
                source = subprocess.Popen(['/usr/bin/python3', str(ROOT / 'tests/file_drag_source.py'),
                                           *(path.as_uri() for path in paths)], env=env,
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
                expected = ' '.join("'" + str(path).replace("'", "'\\''") + "'" for path in paths).encode()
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
