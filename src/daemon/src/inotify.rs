//! A nonblocking inotify instance, shared by the executable-replacement and file-sidebar watches.
use std::{
    ffi::CString,
    fs::File,
    io::{self, Read},
    mem,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::ffi::OsStrExt,
    },
    path::Path,
};

pub(crate) struct Inotify(File);

pub(crate) struct Event<'a> {
    pub watch: i32,
    pub mask: u32,
    /// The entry's name inside a watched directory, empty for events about the directory itself.
    pub name: &'a [u8],
}

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

impl Inotify {
    pub fn new() -> io::Result<Self> {
        let fd = checked(unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) })?;
        Ok(Self(File::from(unsafe { OwnedFd::from_raw_fd(fd) })))
    }

    /// The kernel returns the same descriptor for every path naming one inode.
    pub fn add(&self, path: &Path, mask: u32) -> io::Result<i32> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        checked(unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), name.as_ptr(), mask) })
    }

    /// A watch the kernel already dropped (its directory was deleted) fails harmlessly.
    pub fn remove(&self, watch: i32) {
        unsafe { libc::inotify_rm_watch(self.0.as_raw_fd(), watch) };
    }

    /// Visit pending events. Filesystem activity cannot starve existing clients: reads are bounded, and
    /// unread events retain readiness for the next turn.
    pub fn drain(&mut self, mut visit: impl FnMut(Event<'_>)) -> io::Result<()> {
        let mut bytes = [0u8; 8192];
        for _ in 0..64 {
            let count = match self.0.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let mut offset = 0;
            let header = mem::size_of::<libc::inotify_event>();
            while count - offset >= header {
                // Kernel events need not begin at a Rust byte array's natural alignment.
                let event = unsafe {
                    bytes
                        .as_ptr()
                        .add(offset)
                        .cast::<libc::inotify_event>()
                        .read_unaligned()
                };
                let end = offset
                    .checked_add(header)
                    .and_then(|start| start.checked_add(event.len as usize))
                    .filter(|end| *end <= count)
                    .ok_or_else(|| io::Error::other("invalid inotify event"))?;
                visit(Event {
                    watch: event.wd,
                    mask: event.mask,
                    name: bytes[offset + header..end]
                        .split(|byte| *byte == 0)
                        .next()
                        .unwrap(),
                });
                offset = end;
            }
        }
        Ok(())
    }
}

impl AsRawFd for Inotify {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
