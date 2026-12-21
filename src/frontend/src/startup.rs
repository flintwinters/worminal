//! Detached helpers (the local daemon, link openers) start through the shared GUI-safe spawn
//! boundary: own session, /dev/null stdio (stderr kept while tracing), and a reaper thread.
use std::{
    ffi::CString,
    fs::OpenOptions,
    io,
    os::{fd::AsFd, unix::ffi::OsStrExt},
    path::Path,
    sync::mpsc::{self, Receiver},
    thread,
};

pub fn daemon(path: &Path) -> io::Result<Receiver<io::Result<i32>>> {
    let gui = std::env::current_exe()?;
    detached(
        &[
            CString::new(path.as_os_str().as_bytes())?,
            CString::new("--serve").unwrap(),
        ],
        &[(worminal_workspace::ssh::GUI_ENV, gui.as_os_str())],
    )
}
pub fn open_url(url: &str) -> io::Result<()> {
    detached(
        &[CString::new("xdg-open").unwrap(), CString::new(url)?],
        &[],
    )
    .map(drop)
}
fn detached(
    arguments: &[CString],
    environment: &[(&str, &std::ffi::OsStr)],
) -> io::Result<Receiver<io::Result<i32>>> {
    let null = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    // A traced daemon writes its timing lines into the window's log, on the same clock.
    let stderr = std::io::stderr();
    let errors = if worminal_workspace::trace::enabled() {
        stderr.as_fd()
    } else {
        null.as_fd()
    };
    let pid = worminal_workspace::spawn::start_with_environment(
        arguments,
        &[(null.as_fd(), 0), (null.as_fd(), 1), (errors, 2)],
        true,
        environment,
    )?;
    let (sender, receiver) = mpsc::sync_channel(1);
    // Never kill a successful spawn if waiter setup fails: a daemon may already own restored shells.
    thread::Builder::new()
        .name("worminal-reap".into())
        .spawn(move || {
            let _ = sender.send(worminal_workspace::spawn::wait(pid));
        })?;
    Ok(receiver)
}

pub fn replacement(executable: &Path, token: &str) -> io::Result<worminal_workspace::spawn::Child> {
    let null = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    let pid = worminal_workspace::spawn::start(
        &[
            CString::new(executable.as_os_str().as_bytes())?,
            CString::new("--replace-owner").unwrap(),
            CString::new(token)?,
        ],
        &[(null.as_fd(), 0), (null.as_fd(), 1), (null.as_fd(), 2)],
        true,
    )?;
    worminal_workspace::spawn::own(pid, "worminal-ui-replacement")
}
