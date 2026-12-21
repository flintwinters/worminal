//! Identity and startup of the local workspace connection.
use std::{
    io,
    os::unix::net::UnixStream,
    thread,
    time::{Duration, Instant},
};
use worminal_workspace::socket;

pub(super) fn scope() -> Vec<u8> {
    std::env::var_os("WORMINAL_SHARED_SOCKET_SCOPE")
        .unwrap_or_default()
        .into_encoded_bytes()
}
pub(super) fn uid() -> io::Result<u32> {
    // Socket scopes use the real UID, matching the C clients.
    let status = std::fs::read_to_string("/proc/self/status")?;
    status
        .lines()
        .find(|line| line.starts_with("Uid:"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| io::Error::other("cannot read user identity"))
}
pub(super) fn connect() -> io::Result<UnixStream> {
    socket::connect(uid()?, &scope())
}
pub(super) fn ensure() -> io::Result<()> {
    if connect().is_ok() {
        return Ok(());
    }
    let daemon = std::env::current_exe()?.with_file_name("worminald");
    // posix_spawn is safe after GTK initialization; subsequent windows/reconnects only connect.
    let child = crate::startup::daemon(&daemon)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if connect().is_ok() {
            return Ok(());
        }
        match child.try_recv() {
            Ok(result) => {
                result?;
                return connect().map(|_| ());
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return connect().map(|_| ()),
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            // A slow service may already own restored shells. Leave it running instead of killing unknown live state.
            return Err(io::Error::other("daemon startup timed out"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
