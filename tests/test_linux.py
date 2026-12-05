import os
import select
import signal
import subprocess
import unittest

from tools import linux


class LinuxTest(unittest.TestCase):
    def test_pidfd_signals_only_the_live_process(self):
        child = subprocess.Popen(['sleep', '30'])
        descriptor = linux.pidfd_open(child.pid)
        try:
            linux.pidfd_send_signal(descriptor, signal.SIGKILL)
            self.assertTrue(select.select([descriptor], [], [], 5)[0])
            child.wait()
            with self.assertRaises(ProcessLookupError):
                linux.pidfd_send_signal(descriptor, 0)
        finally:
            os.close(descriptor)
            child.kill()
            child.wait()

    def test_sealed_memfd_rejects_writes(self):
        descriptor = linux.memfd('test')
        try:
            os.write(descriptor, b'x')
            linux.seal(descriptor)
            with self.assertRaises(PermissionError):
                os.write(descriptor, b'y')
        finally:
            os.close(descriptor)

    def test_tools_avoid_spellings_standalone_python_lacks(self):
        pattern = r'\bos\.(pidfd_open|memfd_create|MFD_)|\bsignal\.pidfd_|\bfcntl\.F_(ADD_SEALS|SEAL_)'
        found = subprocess.run(['git', 'grep', '--untracked', '-nE', pattern, '--', '*.py',
                                ':!tests/test_linux.py'], capture_output=True, text=True)
        self.assertEqual((found.returncode, found.stdout), (1, ''))
