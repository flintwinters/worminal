//! Authenticate a master connection and attempt synchronization before opening its bridge.
use crate::{config_sync, remote_install};
use serde_json::{json, Value};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, BufReader, Write},
    os::{
        fd::{AsFd, FromRawFd, RawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command,
    time::Duration,
};
use worminal_config::sync::Prefer;
use worminal_protocol::worp::{devices::validate_endpoint, peer::Message};
use worminal_workspace::cli_schema::Daemon;
use worminal_workspace::ssh;

pub fn peer(scope: &[u8]) -> io::Result<i32> {
    let executable = std::env::current_exe()?;
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    Message::Version(env!("CARGO_PKG_VERSION").into()).send(io::stdout())?;
    let mut request = Message::receive(&mut input)?;
    let upgrading = request == Message::Upgrade;
    if upgrading {
        remote_install::upgrade_peer()?;
        request = Message::receive(&mut input)?;
    }
    match request {
        Message::Config => config_sync::exchange()?,
        _ => return Err(io::Error::other("Expected configuration exchange.")),
    }
    let existing = match Message::receive(input)? {
        Message::Finish => return Ok(0),
        Message::Bridge => false,
        Message::BridgeExisting => true,
        _ => return Err(io::Error::other("Expected a workspace bridge.")),
    };
    if upgrading {
        let mode = if existing {
            Daemon::BridgeExisting
        } else {
            Daemon::Bridge
        };
        return Err(Command::new(executable).arg(mode.name()).exec());
    }
    crate::cli::bridge(scope, existing)?;
    Ok(0)
}

pub(super) fn synchronize(
    endpoint: &str,
    guard: Option<&OsStr>,
) -> io::Result<(UnixStream, ssh::Child, Value)> {
    validate_endpoint(endpoint)?;
    let (mut stream, child) = ssh::connect_peer(endpoint.as_ref(), guard)?;
    remote_install::timeouts(&stream)?;
    let version = match Message::receive(&mut stream) {
        Ok(Message::Version(version)) => version,
        Ok(_) => return Err(io::Error::other("Expected the Worp peer version.")),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            let detail = match child.exit_code(Duration::from_secs(1)) {
                Some(127) => return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("worminald is unavailable on {endpoint}. Check PATH or run worminald install-on-remote {endpoint}."),
                )),
                Some(2) => return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Installed worminald predates Worp peer negotiation. Update it on the remote host.",
                )),
                _ => format!("SSH did not start worminald on {endpoint}."),
            };
            return Err(io::Error::new(io::ErrorKind::NotConnected, detail));
        }
        Err(error) => return Err(io::Error::new(io::ErrorKind::NotConnected, error)),
    };
    let mut result = if version == env!("CARGO_PKG_VERSION") {
        json!({"ok":true, "installed":false, "current":true})
    } else {
        Message::Upgrade.send(&mut stream)?;
        remote_install::upgrade_stream(&mut stream).map_err(io::Error::other)?
    };
    result["endpoint"] = json!(endpoint);
    Ok((stream, child, result))
}

pub fn run(arguments: &[OsString]) -> io::Result<i32> {
    // The service blocks SIGTERM for signalfd. Its helpers inherit that mask across exec.
    // https://man7.org/linux/man-pages/man7/signal.7.html
    unsafe {
        let mut signals: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGTERM);
        if libc::sigprocmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let mut report = report_channel();
    let result = connect(arguments, &mut report);
    if let Err(error) = &result {
        crate::process::diagnostic(&format!("Master connection failed: {error}"));
    }
    result
}

/// Take the view's report pipe (ssh::CONNECT_REPORT_FD) before spawning SSH. Close-on-exec keeps
/// it out of SSH, so the view sees only this helper's report and SSH output can never fill it.
fn report_channel() -> Option<File> {
    let fd: RawFd = std::env::var(ssh::CONNECT_REPORT_ENV).ok()?.parse().ok()?;
    if fd <= 2 || unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: the variable names a descriptor the view opened for exactly this helper.
    Some(unsafe { File::from_raw_fd(fd) })
}

fn connect(arguments: &[OsString], report: &mut Option<File>) -> io::Result<i32> {
    let [endpoint, bridge] = arguments else {
        return Err(io::Error::other("Expected master and bridge mode."));
    };
    let existing = match bridge.to_str().and_then(Daemon::parse) {
        Some(Daemon::Bridge) => false,
        Some(Daemon::BridgeExisting) => true,
        _ => return Err(io::Error::other("Invalid master bridge mode.")),
    };
    let endpoint = endpoint
        .to_str()
        .ok_or_else(|| io::Error::other("SSH endpoint must be UTF-8."))?;
    let (stream, _child) = link(endpoint, existing, report)?;
    let mut history = crate::master_history::Observer::new(endpoint);
    crate::cli::relay_observed(stream, |bytes| history.observe(bytes))?;
    Ok(0)
}

/// Authenticate, attempt version and configuration sync, then open the node's workspace bridge.
/// SSH prompts on the controlling terminal before this returns, so a caller can take it over afterward.
/// When sync fails, the installed daemon still serves the bridge over a fresh connection.
pub(crate) fn link(
    endpoint: &str,
    existing: bool,
    report: &mut Option<File>,
) -> io::Result<(UnixStream, ssh::Child)> {
    let executable = std::env::current_exe()?;
    match synchronized_bridge(endpoint, existing, executable.as_os_str()) {
        Ok(connection) => Ok(connection),
        Err(error) => {
            if error.kind() == io::ErrorKind::NotFound {
                if let Some(report) = report {
                    let _ = writeln!(report, "{error}");
                }
                return Err(error);
            }
            if error.kind() == io::ErrorKind::NotConnected {
                if let Some(report) = report {
                    let _ = writeln!(report, "{} {endpoint}: {error}", ssh::UNREACHABLE_REPORT);
                }
                return Err(error);
            }
            let detail = format!("Synchronization with {endpoint} failed: {error}");
            if let Some(report) = report {
                let _ = writeln!(report, "{detail}");
            }
            crate::process::diagnostic(&format!("{detail}; trying the installed daemon"));
            // A failed phase can leave installer or config bytes in flight. Drop that SSH
            // connection before opening a bridge so those bytes can never reach the view.
            ssh::connect_bridge_guarded(endpoint.as_ref(), existing, executable.as_os_str())
        }
    }
}

pub(super) fn exchange_config(endpoint: &str, stream: &mut UnixStream) -> io::Result<Value> {
    Message::Config.send(&mut *stream)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    config_sync::exchange_with(endpoint, Prefer::Neither, &mut reader, stream)
}

fn synchronized_bridge(
    endpoint: &str,
    existing: bool,
    executable: &OsStr,
) -> io::Result<(UnixStream, ssh::Child)> {
    let (mut stream, child, result) = synchronize(endpoint, Some(executable))?;
    if result.get("current").is_none() {
        crate::process::diagnostic(&format!("Remote upgrade: {result}"));
    }
    let config = exchange_config(endpoint, &mut stream)?;
    if config["conflicts"]
        .as_array()
        .is_some_and(|c| !c.is_empty())
    {
        crate::process::diagnostic(&format!("Remote configuration sync: {config}"));
    }
    let bridge = if existing {
        Message::BridgeExisting
    } else {
        Message::Bridge
    };
    bridge.send(&mut stream)?;
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok((stream, child))
}

/// posix_spawn has no parent-death action. Set it here before exec, without GUI fork callbacks.
/// Checking the parent after prctl also closes the race where the proxy died before this ran.
pub fn ssh_child(arguments: &[OsString]) -> io::Result<i32> {
    let parent: libc::pid_t = arguments
        .first()
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse().ok())
        .filter(|parent| *parent > 1)
        .ok_or_else(|| io::Error::other("Invalid SSH owner."))?;
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::getppid() != parent {
            return Err(io::Error::other("SSH owner exited before startup."));
        }
    }
    if arguments.get(1).is_none_or(|program| program != "ssh") {
        return Err(io::Error::other("Invalid guarded SSH command."));
    }
    Err(Command::new("ssh").args(&arguments[2..]).exec())
}
