//! Each command has one executable that implements it; the other replaces itself with that one.
//! `worminald` implements every non-window command and `worminal` hosts windows, so both accept
//! exactly the `cli_schema` vocabulary regardless of which name the caller typed.
use crate::cli_schema::is_window;
use std::{
    ffi::{OsStr, OsString},
    io,
    os::unix::{ffi::OsStrExt, process::CommandExt},
    process::Command,
};

/// Candidate builds ship their GUI host under the launcher's development name.
const WINDOW_HOSTS: [&str; 2] = ["worminal", "worminal-rust-launcher"];

fn exec(program: &OsStr, arguments: &[OsString]) -> io::Error {
    Command::new(program).args(&arguments[1..]).exec()
}

/// Returns for window commands; otherwise replaces this process with the daemon, which owns them.
pub fn proxy_to_daemon(arguments: &[OsString]) -> io::Result<()> {
    if is_window(arguments) {
        return Ok(());
    }
    let daemon = worminal_protocol::WORKSPACE_DAEMON;
    let daemon = std::env::current_exe()?.with_file_name(OsStr::from_bytes(daemon.to_bytes()));
    Err(exec(daemon.as_os_str(), arguments))
}

/// Replaces the daemon with the sibling GUI host for a window command. Headless installs have none.
pub fn exec_window_host(arguments: &[OsString]) -> io::Error {
    let current = match std::env::current_exe() {
        Ok(current) => current,
        Err(error) => return error,
    };
    for name in WINDOW_HOSTS {
        let host = current.with_file_name(name);
        if host.is_file() {
            return exec(host.as_os_str(), arguments);
        }
    }
    io::Error::new(
        io::ErrorKind::NotFound,
        "Window commands need a display; this headless install has no worminal GUI host. \
         Run worminald --help for the commands available here.",
    )
}
