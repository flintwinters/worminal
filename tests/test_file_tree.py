"""A view's folder clicks expand, collapse and browse a tab's file sidebar tree in the owning daemon, which lists the
folder's manage.py commands for views that negotiated them."""
import os
import shutil
import struct
import unittest

from test_agent_api import AgentApiFixture
import test_preview_workspace as workspace
from test_preview_workspace import number, send, string, wait_kind

WIRE_FOCUS, WIRE_CAPABILITIES, WIRE_FILES, WIRE_EXPAND_DIRECTORY, WIRE_BROWSE_DIRECTORY = 4, 28, 45, 46, 47
WIRE_FEATURE_FILES, WIRE_FEATURE_FILE_COMMANDS = 1 << 11, 1 << 12
MANAGE = '''@app.command()
def check_all():
    pass


@app.command("db:migrate")
def migrate():
    pass
'''


def tree(payload):
    """A WIRE_FILES body as its directory, (depth, kind, name) entries and commands, None when the body has none."""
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
    commands = [text() for _ in range(integer())] if payload else None
    assert not payload, f'trailing bytes {payload!r}'
    return directory, entries, commands


class FileTreeTest(AgentApiFixture, unittest.TestCase):
    config = 'worminal: {file_sidebar: true}\n'

    def setUp(self):
        super().setUp()
        self.root = workspace.CHECKS / f'file-tree-{os.getpid()}'
        (self.root / 'src/inner').mkdir(parents=True)
        (self.root / 'src/lib.rs').write_text('')
        (self.root / 'README').write_text('')
        self.addCleanup(shutil.rmtree, self.root)

    def listing(self, tab, wanted, commands=None):
        """The tab's next listing of `wanted` entries and `commands`; earlier listings may still be in flight."""
        for _ in range(16):
            _, entries, listed = tree(wait_kind(self.fixture.peer, WIRE_FILES, tab)[1])
            if (entries, listed) == (wanted, commands):
                return
        self.fail(f'never listed {wanted} with {commands}; last {entries} with {listed}')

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

    def test_saving_manage_py_lists_its_commands(self):
        peer = self.fixture.peer
        send(peer, WIRE_CAPABILITIES, payload=number(WIRE_FEATURE_FILES | WIRE_FEATURE_FILE_COMMANDS))
        tab = self.fixture.start_tab('exec cat', self.root)
        send(peer, WIRE_FOCUS, tab, number(80) + number(24))
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'README')])
        # Written in place, so only the close after writing, not the create, sees the commands.
        (self.root / 'manage.py').write_text(MANAGE)
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'manage.py'), (0, 0, 'README')], ['check-all', 'db:migrate'])

    def test_views_without_the_feature_receive_listings_without_commands(self):
        peer = self.fixture.peer
        (self.root / 'manage.py').write_text(MANAGE)
        send(peer, WIRE_CAPABILITIES, payload=number(WIRE_FEATURE_FILES))
        tab = self.fixture.start_tab('exec cat', self.root)
        send(peer, WIRE_FOCUS, tab, number(80) + number(24))
        self.listing(tab, [(0, 1, 'src'), (0, 0, 'manage.py'), (0, 0, 'README')])


if __name__ == '__main__':
    unittest.main()
