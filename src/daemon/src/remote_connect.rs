//! Open the installed master bridge and synchronize over a separate SSH session.
use crate::{config_sync, remote_install};
use serde_json::json;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, BufReader, Write},
    os::{
        fd::{FromRawFd, RawFd},
        unix::process::CommandExt,
    },
    process::Command,
};
use worminal_config::sync::Prefer;
use worminal_protocol::worp::devices::validate_endpoint;
use worminal_workspace::cli_schema::Daemon;
use worminal_workspace::ssh;

/// Version and configuration sync share a stream that never carries Worp.
fn code() -> String {
    format!(
        "{}\n\
request=header(sys.stdin.buffer.raw)\n\
if request != {{'config': True}}: raise SystemExit(1)\n\
status=subprocess.call([str(PREFIX/'bin/worminald'), 'config', 'exchange'])\n\
message({{'config_done': status == 0}})\n",
        remote_install::code("upgrade")
    )
}

pub fn run(arguments: &[OsString]) -> io::Result<i32> {
    // The service blocks SIGTERM for signalfd. This helper and its SSH children
    // must receive owner-death and explicit termination signals normally.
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
    validate_endpoint(endpoint)?;
    let executable = std::env::current_exe()?;
    let (stream, bridge_child) =
        ssh::connect_bridge_guarded(endpoint.as_ref(), existing, executable.as_os_str())?;
    let mut history = crate::master_history::Observer::new(endpoint);
    let mut live = false;
    let relay = crate::cli::relay_observed(stream, |bytes| {
        if history.observe(bytes) {
            live = true;
            let endpoint = endpoint.to_owned();
            let executable = executable.clone();
            let mut report = report.take();
            if let Err(error) = std::thread::Builder::new()
                .name("worminal-master-sync".into())
                .spawn(move || {
                    if let Err(error) = synchronize(&endpoint, executable.as_os_str()) {
                        let detail =
                            format!("Background synchronization with {endpoint} failed: {error}");
                        crate::process::diagnostic(&detail);
                        if let Some(report) = &mut report {
                            let _ = writeln!(report, "{detail}");
                        }
                    }
                })
            {
                crate::process::diagnostic(&format!(
                    "Cannot start master synchronization: {error}"
                ));
            }
        }
    });
    drop(bridge_child);
    if !live && matches!(relay, Ok(true)) {
        // An installed bridge may be missing or too old. Sync so the next retry can
        // attach to the updated daemon. Batch mode also suppresses prompts after cancellation.
        if let Err(error) = synchronize(endpoint, executable.as_os_str()) {
            if let Some(report) = report {
                let detail = if error.kind() == io::ErrorKind::NotConnected {
                    format!("{} {endpoint}: {error}", ssh::UNREACHABLE_REPORT)
                } else {
                    format!("Synchronization with {endpoint} failed: {error}")
                };
                let _ = writeln!(report, "{detail}");
            }
        }
        return Err(io::Error::other(
            "Remote bridge closed before sending a tab catalog.",
        ));
    }
    relay?;
    Ok(0)
}

fn synchronize(endpoint: &str, executable: &OsStr) -> io::Result<()> {
    let (mut stream, _child) = ssh::connect_python_guarded(endpoint.as_ref(), &code(), executable)?;
    let mut result = remote_install::upgrade_stream(&mut stream)?;
    result["endpoint"] = json!(endpoint);
    if result.get("current").is_none() {
        crate::process::diagnostic(&format!("Remote upgrade: {result}"));
    }
    writeln!(stream, "{}", json!({"config": true}))?;
    stream.flush()?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let config = config_sync::exchange_with(endpoint, Prefer::Neither, &mut reader, &mut stream)?;
    if remote_install::receive(&mut reader)?["config_done"] != true {
        return Err(io::Error::other("Remote configuration exchange failed."));
    }
    if config["conflicts"]
        .as_array()
        .is_some_and(|c| !c.is_empty())
    {
        crate::process::diagnostic(&format!("Remote configuration sync: {config}"));
    }
    Ok(())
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
