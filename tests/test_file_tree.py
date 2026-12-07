"""A view's folder clicks expand, collapse and browse a tab's file sidebar tree in the owning daemon."""
import os
import shutil
import struct
import unittest

from test_agent_api import AgentApiFixture
import test_preview_workspace as workspace
from test_preview_workspace import number, send, string, wait_kind

WIRE_FOCUS, WIRE_CAPABILITIES, WIRE_FILES, WIRE_EXPAND_DIRECTORY, WIRE_BROWSE_DIRECTORY = 4, 28, 45, 46, 47
WIRE_FEATURE_FILES = 1 << 11


def tree(payload):
    """A WIRE_FILES body as its directory and (depth, kind, name) entries."""
    def integer():
        nonlocal payload
        value, payload = struct.unpack('!I', payload[:4])[0], payload[4:]
        return value

    def text():
        nonlocal payload
        length = integer()
        value, payload = payload[:length].decode(), payload[length:]
        return value

    directory, _flags = text(), integer()
    entries = []
    for _ in range(integer()):
        kind, depth = integer(), integer()
        integer(), integer(), integer()
        entries.append((depth, kind, text()))
    return directory, entries


class FileTreeTest(AgentApiFixture, unittest.TestCase):
    config = 'worminal: {file_sidebar: true}\n'

    def setUp(self):
        super().setUp()
        self.root = workspace.CHECKS / f'file-tree-{os.getpid()}'
        (self.root / 'src/inner').mkdir(parents=True)
        (self.root / 'src/lib.rs').write_text('')
        (self.root / 'README').write_text('')
        self.addCleanup(shutil.rmtree, self.root)

    def listing(self, tab, wanted):
        """The tab's next listing whose entries are `wanted`; earlier listings may still be in flight."""
        for _ in range(16):
            _, entries = tree(wait_kind(self.fixture.peer, WIRE_FILES, tab)[1])
            if entries == wanted:
                return
        self.fail(f'never listed {wanted}; last {entries}')

    def expand(self, tab, path, expanded):
        send(self.fixture.peer, WIRE_EXPAND_DIRECTORY, tab, number(expanded) + string(str(path)))

    def test_expanding_nests_a_folders_entries_and_collapsing_removes_them(self):
        peer = self.fixture.peer
        send(peer, WIRE_CAPABILITIES, payload=number(WIRE_FEATURE_FILES))
        tab = self.fixture.start_tab('exec cat', self.root)
        send(peer, WIRE_FOCUS, tab, number(80) + number(24))
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'README')])
        self.expand(tab, self.root / 'src', True)
        self.listing(tab, [(0, 2, 'src'), (1, 1, 'inner'), (1, 0, 'lib.rs'), (0, 0, 'README')])
        self.expand(tab, self.root / 'src', False)
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'README')])

    def test_browsing_lists_another_folder_while_the_shell_stays(self):
        peer = self.fixture.peer
        send(peer, WIRE_CAPABILITIES, payload=number(WIRE_FEATURE_FILES))
        tab = self.fixture.start_tab('exec cat', self.root)
        send(peer, WIRE_FOCUS, tab, number(80) + number(24))
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'README')])
        send(peer, WIRE_BROWSE_DIRECTORY, tab, string(str(self.root / 'src')))
        self.listing(tab, [(0, 1, 'inner'), (0, 0, 'lib.rs')])
        send(peer, WIRE_BROWSE_DIRECTORY, tab, string(str(self.root)))
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'README')])


if __name__ == '__main__':
    unittest.main()
