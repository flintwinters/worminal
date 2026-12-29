"""Linux primitives for every Python that runs these tools.

uv's standalone interpreters are built against old C libraries and omit pidfds, memfds and file
seals even on kernels that support them. Use these instead of the os, signal and fcntl spellings.
"""
import ctypes
import fcntl
import os

# One number on every Linux architecture Worminal targets.
_SEND_SIGNAL, _PIDFD_OPEN = 424, 434
# Kernel ABI values from linux/memfd.h and linux/fcntl.h.
_MFD_CLOEXEC, _MFD_ALLOW_SEALING = 1, 2
_F_ADD_SEALS = 1033
_SEAL_ALL = 0x1 | 0x2 | 0x4 | 0x8  # seal, shrink, grow, write
_libc = ctypes.CDLL(None, use_errno=True)


def _checked(result):
    if result < 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))  # Maps ESRCH to ProcessLookupError.
    return result


def _syscall(*args):
    return _checked(_libc.syscall(*(ctypes.c_long(arg) for arg in args)))


def pidfd_open(pid):
    """A new close-on-exec descriptor for `pid`; the caller closes it."""
    return _syscall(_PIDFD_OPEN, pid, 0)


def pidfd_send_signal(descriptor, number):
    _syscall(_SEND_SIGNAL, descriptor, number, 0, 0)


def memfd(name):
    """A new close-on-exec, sealable memory file; the caller closes it."""
    return _checked(_libc.memfd_create(name.encode(), _MFD_CLOEXEC | _MFD_ALLOW_SEALING))


def seal(descriptor):
    """Permanently forbid writes, resizes and further seals."""
    fcntl.fcntl(descriptor, _F_ADD_SEALS, _SEAL_ALL)


def sealed(descriptor):
    return fcntl.fcntl(descriptor, 1034) & _SEAL_ALL == _SEAL_ALL
