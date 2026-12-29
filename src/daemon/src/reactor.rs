//! Poll file descriptors and signals. The service decides what to run.
use std::{
    cell::Cell,
    io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    ptr,
};

pub(crate) struct Interest {
    pub fd: RawFd,
    pub read: bool,
    pub write: bool,
}
pub(crate) struct Ready {
    pub index: usize,
    pub read: bool,
    pub write: bool,
}

pub(crate) fn wait(interests: &[Interest], timeout_ns: Option<i64>) -> io::Result<Vec<Ready>> {
    let mut poll = PollSet::default();
    for interest in interests {
        poll.push(interest.fd, interest.read, interest.write);
    }
    let ready = poll.wait(timeout_ns)?;
    Ok(ready.collect())
}

/// Rebuild interests each turn but retain capacity across wakeups. Ready events
/// borrow the completed poll so dispatch never needs a second event buffer.
#[derive(Default)]
pub(crate) struct PollSet(Vec<libc::pollfd>);

impl PollSet {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn push(&mut self, fd: RawFd, read: bool, write: bool) {
        self.0.push(libc::pollfd {
            fd,
            events: (if read { libc::POLLIN } else { 0 }) | (if write { libc::POLLOUT } else { 0 }),
            revents: 0,
        });
    }
    pub fn wait(
        &mut self,
        timeout_ns: Option<i64>,
    ) -> io::Result<impl Iterator<Item = Ready> + '_> {
        #[cfg(feature = "heap-profile")]
        let profiler = crate::heap_profile::ACTIVE.get();
        #[cfg(feature = "heap-profile")]
        if let Some(profile) = profiler {
            self.push(profile.fd(), true, false);
        }
        let descriptors = &mut self.0;
        let timeout = timeout_ns.map(|ns| libc::timespec {
            tv_sec: ns.max(0) / 1_000_000_000,
            tv_nsec: ns.max(0) % 1_000_000_000,
        });
        let status = unsafe {
            libc::ppoll(
                descriptors.as_mut_ptr(),
                descriptors.len() as libc::nfds_t,
                timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
                ptr::null(),
            )
        };
        #[cfg(feature = "heap-profile")]
        if let Some(profile) = profiler {
            let request = descriptors.pop().unwrap();
            if status > 0 && request.revents != 0 {
                if let Err(error) = profile.capture() {
                    crate::process::error(&format!("Heap profile failed: {error}"));
                }
            }
        }
        if status < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                descriptors.clear();
            } else {
                return Err(crate::process::operation("workspace ppoll", error));
            }
        }
        Ok(descriptors
            .iter()
            .enumerate()
            .filter_map(|(index, descriptor)| {
                (descriptor.revents != 0).then_some(Ready {
                    index,
                    read: descriptor.revents
                        & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)
                        != 0,
                    write: descriptor.revents & libc::POLLOUT != 0,
                })
            }))
    }
}

pub(crate) struct Signals {
    descriptor: OwnedFd,
    original: libc::sigset_t,
    stopping: Cell<bool>,
}

impl Signals {
    pub(crate) fn new() -> io::Result<Self> {
        Self::with_extra(&[])
    }

    pub(crate) fn with_extra(extra: &[libc::c_int]) -> io::Result<Self> {
        unsafe {
            let mut mask: libc::sigset_t = mem::zeroed();
            let mut original: libc::sigset_t = mem::zeroed();
            libc::sigemptyset(&mut mask);
            for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD]
                .into_iter()
                .chain(extra.iter().copied())
            {
                libc::sigaddset(&mut mask, signal);
            }
            if libc::sigprocmask(libc::SIG_BLOCK, &mask, &mut original) < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = libc::signalfd(-1, &mask, libc::SFD_CLOEXEC | libc::SFD_NONBLOCK);
            if fd < 0 {
                let error = io::Error::last_os_error();
                libc::sigprocmask(libc::SIG_SETMASK, &original, ptr::null_mut());
                return Err(error);
            }
            Ok(Self {
                descriptor: OwnedFd::from_raw_fd(fd),
                original,
                stopping: Cell::new(false),
            })
        }
    }

    pub(crate) fn fd(&self) -> RawFd {
        self.descriptor.as_raw_fd()
    }

    pub(crate) fn shutdown_requested(&self) -> io::Result<bool> {
        let mut shutdown = self.stopping.get();
        for _ in 0..64 {
            let mut event = mem::MaybeUninit::<libc::signalfd_siginfo>::uninit();
            let bytes = unsafe {
                libc::read(
                    self.fd(),
                    event.as_mut_ptr().cast(),
                    mem::size_of_val(&event),
                )
            };
            if bytes < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if bytes as usize != mem::size_of::<libc::signalfd_siginfo>() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "incomplete service signal record",
                ));
            }
            let event = unsafe { event.assume_init() };
            shutdown |= matches!(
                event.ssi_signo as i32,
                libc::SIGTERM | libc::SIGINT | libc::SIGHUP
            );
        }
        self.stopping.set(shutdown);
        Ok(shutdown)
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stopping.get()
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        unsafe {
            libc::sigprocmask(libc::SIG_SETMASK, &self.original, ptr::null_mut());
        }
    }
}
