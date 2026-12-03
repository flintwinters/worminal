"""A stalled file system (an unreachable hard NFS mount) must never stall the daemon.

Each test freezes a private FUSE mount so that touching it blocks uninterruptibly, provokes one daemon path that
used to touch it on the event loop, and requires the daemon to keep answering. Thawing then shows the deferred
work completing.
"""
import os
import time
import unittest
import uuid

from fuse_stall import StallingMount
from test_agent_api import AgentApiFixture
import test_preview_workspace as workspace
from test_preview_workspace import number, send, wait_kind

WIRE_FOCUS, WIRE_CAPABILITIES, WIRE_FILES, WIRE_FEATURE_FILES = 4, 28, 45, 1 << 11
ANSWER_SECONDS = 2


class FileStallTest(AgentApiFixture, unittest.TestCase):
    config = 'worminal: {file_sidebar: true}\n'

    def setUp(self):
        self.mount = StallingMount(workspace.CHECKS / f'stall-{os.getpid()}-{uuid.uuid4().hex}')
        self.addCleanup(self.mount.path.rmdir)
        self.addCleanup(self.mount.close)
        super().setUp()
        # Blocked shells hold the daemon's tabs open; release them before the workspace stops.
        self.addCleanup(self.mount.thaw)

    def assert_answers(self):
        started = time.monotonic()
        tabs = self.api('list')['tabs']
        self.assertLess(time.monotonic() - started, ANSWER_SECONDS)
        return tabs

    def directory_of(self, tab):
        return next(entry['directory'] for entry in self.api('list')['tabs'] if entry['id'] == tab)

    def await_directory(self, tab, directory):
        deadline = time.monotonic() + 5
        while self.directory_of(tab) != directory:
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.05)

    def test_listing_a_stalled_directory(self):
        peer = self.fixture.peer
        send(peer, WIRE_CAPABILITIES, payload=number(WIRE_FEATURE_FILES))
        stalled = self.fixture.start_tab('exec cat', self.mount.path / 'sub')
        elsewhere = self.fixture.start_tab('exec cat', workspace.CHECKS)
        size = number(80) + number(24)
        send(peer, WIRE_FOCUS, stalled, size)
        wait_kind(peer, WIRE_FILES, stalled)
        send(peer, WIRE_FOCUS, elsewhere, size)
        # Its listing proves a turn ran with the stalled tab hidden, dropping that tab's listing and watch.
        wait_kind(peer, WIRE_FILES, elsewhere)
        self.mount.freeze()
        # Showing the tab again lists its directory afresh and watches it again.
        send(peer, WIRE_FOCUS, stalled, size)
        self.assert_answers()
        self.mount.thaw()
        wait_kind(peer, WIRE_FILES, stalled)

    def test_opening_a_tab_in_a_stalled_directory(self):
        directory = str(self.mount.path / 'sub')
        self.mount.freeze()
        started = time.monotonic()
        tab = self.api('open', '--cwd', directory, '--', '/bin/cat')['id']
        self.assertLess(time.monotonic() - started, ANSWER_SECONDS)
        self.assert_answers()
        self.mount.thaw()
        self.await_directory(tab, directory)

    def test_inspecting_a_program_run_from_a_stalled_mount(self):
        program = str(self.mount.path / 'sleep')
        tab = self.api('open', '--cwd', workspace.CHECKS, '--', program, '1000')['id']
        deadline = time.monotonic() + 5
        while (self.api('list')['tabs'][0]['state']['foreground'] or {}).get('executable') != program:
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.05)
        self.mount.freeze()
        [observed] = self.assert_answers()
        self.assertEqual(observed['id'], tab)
        self.assertEqual(observed['state']['foreground']['executable'], program)


if __name__ == '__main__':
    unittest.main()
