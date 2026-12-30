use crate::{
    process,
    queue::Queue,
    reactor::{self, Interest},
};
use std::{
    ffi::OsString,
    io::{self, Read},
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    process::Child,
    thread,
    time::{Duration, Instant},
};
use worminal_protocol::worp::{
    commands::{Command, CommandKind},
    events::EventKind,
    session::Session,
};
use worminal_protocol::*;
use worminal_workspace::{
    browser_target, cli_output,
    cli_schema::{AttachOption, Daemon, TerminalOption, Window},
    socket,
};

fn connect(scope: &[u8]) -> io::Result<std::os::unix::net::UnixStream> {
    socket::connect(process::uid(), scope)
}

fn ensure(scope: &[u8]) -> io::Result<(std::os::unix::net::UnixStream, Option<Child>)> {
    if let Ok(socket) = connect(scope) {
        return Ok((socket, None));
    }
    let mut command = process::detached_command(&std::env::current_exe()?);
    let mut child = command.arg(Daemon::Serve.name()).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(socket) = connect(scope) {
            return Ok((socket, Some(child)));
        }
        if child.try_wait()?.is_some() {
            // Another concurrent launcher may have won the bind race.
            return connect(scope).map(|socket| (socket, None));
        }
        if Instant::now() >= deadline {
            // A failed unpublished startup owns no transferred processes. Do not leave it running.
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "workspace service did not become ready",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn bridge(scope: &[u8], existing: bool) -> io::Result<()> {
    let (socket, mut child) = if existing {
        (connect(scope)?, None)
    } else {
        ensure(scope)?
    };
    let result = relay(socket);
    if let Some(child) = &mut child {
        let _ = child.try_wait();
    }
    result
}

/// Bounded bidirectional transport, shared by local bridges and authenticated remote views.
pub(crate) fn relay(socket: std::os::unix::net::UnixStream) -> io::Result<()> {
    relay_observed(socket, |_| {})
}

pub(crate) fn relay_observed(
    mut socket: std::os::unix::net::UnixStream,
    mut observe: impl FnMut(&[u8]),
) -> io::Result<()> {
    socket.set_nonblocking(true)?;
    let mut input = process::StdioDescriptor::new(0)?;
    let mut output = process::StdioDescriptor::new(1)?;
    let mut incoming = Queue::new(WORKSPACE_IO_BYTES as usize);
    let mut outgoing = Queue::new(WORKSPACE_IO_BYTES as usize);
    loop {
        let interests = [
            Interest {
                fd: 0,
                read: incoming.is_empty(),
                write: false,
            },
            Interest {
                fd: socket.as_raw_fd(),
                read: outgoing.is_empty(),
                write: !incoming.is_empty(),
            },
            Interest {
                fd: 1,
                read: false,
                write: !outgoing.is_empty(),
            },
        ];
        for ready in reactor::wait(&interests, None)? {
            if ready.index == 2 && ready.read && !ready.write {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if ready.index == 0 || (ready.index == 1 && ready.read && outgoing.is_empty()) {
                let mut bytes = [0u8; WORKSPACE_IO_BYTES as usize];
                let count = if ready.index == 0 {
                    input.read(&mut bytes)
                } else {
                    socket.read(&mut bytes)
                };
                match count {
                    Ok(0) => return Ok(()),
                    Ok(count) => {
                        if ready.index == 0 {
                            incoming.append(&bytes[..count])?;
                        } else {
                            observe(&bytes[..count]);
                            outgoing.append(&bytes[..count])?;
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
            if ready.index == 1 && ready.write {
                incoming.flush(&mut socket, WORKSPACE_IO_BYTES as usize)?;
            }
            if ready.index == 2 && ready.write {
                outgoing.flush(&mut output, WORKSPACE_IO_BYTES as usize)?;
            }
        }
    }
}

/// The public frontend entry point: the same framed v2 stream as `api --session`, locally or through
/// the authenticated, version-synced master bridge that GUI `--master` views use.
fn attach(scope: &[u8], arguments: &[OsString]) -> io::Result<i32> {
    let (mut master, mut existing) = (None, false);
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        match argument.to_str().and_then(AttachOption::parse) {
            Some(AttachOption::Master) if master.is_none() => {
                master = Some(arguments.next().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--master needs an SSH endpoint.",
                    )
                })?);
            }
            Some(AttachOption::Existing) if !existing => existing = true,
            _ => {
                eprintln!("{}", cli_output::error(reference(Daemon::Attach)));
                return Ok(2);
            }
        }
    }
    let Some(endpoint) = master else {
        bridge(scope, existing)?;
        return Ok(0);
    };
    let mode = if existing {
        Daemon::BridgeExisting
    } else {
        Daemon::Bridge
    };
    crate::remote_connect::run(&[endpoint.clone(), mode.name().into()])
}

/// The view speaks the same Worp stream to a local daemon or to a master's synchronized bridge.
/// SSH authenticates before the view takes over the terminal; the link lives as long as the view.
fn terminal(scope: &[u8], arguments: &[OsString]) -> io::Result<i32> {
    match arguments {
        [] => crate::terminal_view::run(|| ensure(scope).map(|(socket, _)| socket))?,
        [option, endpoint] if TerminalOption::Master.matches(option) => {
            let endpoint = endpoint.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "SSH endpoint must be UTF-8.")
            })?;
            let (socket, _ssh) = crate::remote_connect::link(endpoint, false, &mut None)?;
            crate::terminal_view::run(|| Ok(socket))?;
        }
        _ => {
            eprintln!("{}", cli_output::error(reference(Daemon::Terminal)));
            return Ok(2);
        }
    }
    Ok(0)
}

const ATTACH_HELP: &str = "\
worminald attach [--master HOST[:PORT]] [--existing]
Speak framed Worp v2 on stdin/stdout to this node's daemon, starting it (and restoring its tabs)
unless --existing. With --master, first authenticate over SSH and sync versions and configuration,
exactly as `worminal --master` views do, then bridge to that node's daemon. The stream is the same
as `api --session`; alternative frontends need only worminal_protocol or `worminald api help session`.
Under the INPUT feature send KEY/MOUSE/PASTE/WHEEL and the daemon encodes them with live modes.
";

const RECOVER_HELP: &str = "\
worminald recover list
  List recovery checkpoints for this workspace as JSON, newest first.
  IDs are based on the Unix time when the checkpoint was archived.
worminald recover restore ID
  Append fresh terminal and browser tabs from a checkpoint to the running workspace.
  Open Worminal first. Existing tabs and processes stay open. A restore opens every
  recipe in the checkpoint, so repeating it can create duplicate tabs.
";

fn recover(scope: &[u8], arguments: &[OsString]) -> io::Result<i32> {
    use worminal_workspace::recovery::History;
    match arguments {
        [list] if list == "list" => {
            let history = History::for_scope(&crate::service::recovery_root(), scope)?;
            let checkpoints: Vec<_> = history
                .list()?
                .into_iter()
                .map(|point| serde_json::json!({"id": point.id, "tabs": point.tabs}))
                .collect();
            println!("{}", serde_json::json!({"checkpoints": checkpoints}));
            Ok(0)
        }
        [restore, id] if restore == "restore" => {
            let id = id.to_str().and_then(|id| id.parse().ok()).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Use an ID from worminald recover list.",
                )
            })?;
            let status = request(scope, CommandKind::RecoverTabs(id))?;
            if status == 0 {
                println!(
                    "{}",
                    cli_output::text(format!("Opened tabs from recovery checkpoint {id}."))
                );
            }
            Ok(status)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Run worminald recover --help.",
        )),
    }
}

/// Only the browser target is optional; resolve() supplies the shared browser home.
fn browser_command(scope: &[u8], command: Daemon, operands: &[OsString]) -> io::Result<i32> {
    let kind = match (command, operands) {
        (Daemon::SshWebProxy, [endpoint]) => {
            let endpoint = endpoint.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "SSH endpoint must be UTF-8")
            })?;
            let recipe =
                browser_target::ssh_proxy(endpoint, worminal_workspace::WORKSPACE_BROWSER_HOME)?;
            CommandKind::ReplaceBrowser(recipe.into_bytes())
        }
        (Daemon::NewBrowser, [] | [_]) => {
            let target = browser_target::resolve(operands.first().map(OsString::as_os_str))?;
            CommandKind::ReplaceBrowser(target)
        }
        _ => return Ok(usage(command)),
    };
    process::ignore_hangup();
    request(scope, kind)
}

/// `worminald OPTION --help` for a window option, without starting a GUI. `-e --help` runs a
/// program named --help, as it always has.
fn window_option_help(arguments: &[OsString]) -> Option<String> {
    let [_, option, help] = arguments else {
        return None;
    };
    let option = option.to_str().and_then(Window::parse)?;
    if !Daemon::Help.matches(help) || option == Window::Execute {
        return None;
    }
    let entry = option.entry();
    Some(format!(
        "worminald {} {}\n{}",
        entry.names.join(" | "),
        entry.arguments,
        entry.summary
    ))
}

/// Master links belong to this daemon's workspace; an SSH endpoint names one. Detaching without an
/// operand names them all, but an explicitly empty operand (an unset variable) is refused.
fn master(command: Daemon, operands: &[OsString]) -> io::Result<i32> {
    use worminal_protocol::worp::commands::MasterOperation;
    let host = match operands {
        [] if command == Daemon::DetachMaster => std::ffi::OsStr::new(""),
        [host] if !host.is_empty() && host.as_bytes()[0] != b'-' => host,
        _ => return Ok(usage(command)),
    };
    let operation = if command == Daemon::DetachMaster {
        MasterOperation::Detach
    } else {
        MasterOperation::Close
    };
    worminal_workspace::broker::master_action(operation, host)?;
    Ok(0)
}

fn usage(command: Daemon) -> i32 {
    let entry = command.entry();
    eprintln!(
        "{}",
        cli_output::error(format!(
            "usage: worminald {} {}",
            command.name(),
            entry.arguments
        ))
    );
    2
}

fn request(scope: &[u8], kind: CommandKind) -> io::Result<i32> {
    let socket = connect(scope)
        .map_err(|_| io::Error::other("No workspace service is running in this scope."))?;
    let handoff = matches!(kind, CommandKind::Transfer { .. });
    let timeout = if handoff {
        u64::from(worminal_workspace::handoff::HANDOFF_TIMEOUT_SECONDS)
    } else {
        3
    };
    socket.set_read_timeout(Some(Duration::from_secs(timeout)))?;
    socket.set_write_timeout(Some(Duration::from_secs(timeout)))?;
    let mut session = Session::new(socket.try_clone()?, socket);
    session.send(&Command::new(0, kind))?;
    let event = session.receive()?;
    if matches!(event.kind, EventKind::CommandDone) {
        return Ok(0);
    }
    let error = match event.kind {
        EventKind::Error(bytes) => bytes,
        _ => b"Workspace service rejected the command.".to_vec(),
    };
    eprintln!("{}", cli_output::error(String::from_utf8_lossy(&error)));
    Ok(1)
}

/// The same detail providers serve native help and the dynamically enumerated search corpus.
fn detail(command: Daemon) -> Option<String> {
    match command {
        Daemon::Help => Some(format!(
            "{}{}",
            crate::api_help::overview(),
            worminal_workspace::cli_help::window()
        )),
        Daemon::Api => Some(format!(
            "{}{}",
            crate::api::help(),
            crate::api_help::index()
        )),
        Daemon::Attach => Some(format!("{ATTACH_HELP}{}", AttachOption::GROUP.reference())),
        Daemon::Terminal => Some(format!(
            "{}{}",
            crate::terminal_view::HELP,
            TerminalOption::GROUP.reference()
        )),
        Daemon::Config => Some(crate::config_cli::reference()),
        Daemon::ListMasters => Some(crate::master_history::HELP.to_owned()),
        Daemon::Recover => Some(RECOVER_HELP.to_owned()),
        Daemon::InstallRemote => Some(crate::remote_install::HELP.to_owned()),
        Daemon::UpgradeRemote => Some(crate::remote_install::UPGRADE_HELP.to_owned()),
        Daemon::Update => Some(crate::remote_install::UPDATE_HELP.to_owned()),
        _ => None,
    }
}

pub(crate) fn reference(command: Daemon) -> String {
    detail(command).unwrap_or_else(|| {
        let entry = command.entry();
        format!(
            "worminald {} {}\n{}\n",
            entry.names.join(" | "),
            entry.arguments,
            entry.summary
        )
    })
}

pub(crate) fn help_documents() -> Vec<(String, String)> {
    let mut documents = worminal_workspace::cli_schema::documents();
    documents.extend(Daemon::ALL.iter().filter_map(|command| {
        detail(*command).map(|text| {
            let help = if *command == Daemon::Help {
                "worminald --help".to_owned()
            } else {
                format!("worminald {} --help", command.name())
            };
            (help, text)
        })
    }));
    documents.extend(crate::api_help::documents());
    documents
}

fn service_command(scope: &[u8], command: Option<Daemon>) -> io::Result<Option<i32>> {
    match command {
        Some(Daemon::Serve) => {
            process::prepare_service()?;
            crate::serve(scope)?;
        }
        Some(Daemon::UpgradeReceiver | Daemon::HandoffReceiver) => {
            process::prepare_service()?;
            crate::service::receive_upgrade(scope, command == Some(Daemon::HandoffReceiver))?;
        }
        Some(Daemon::Peer) => return crate::remote_connect::peer(scope).map(Some),
        Some(Daemon::Bridge | Daemon::BridgeExisting) => {
            bridge(scope, command == Some(Daemon::BridgeExisting))?;
        }
        Some(Daemon::Stop) => {
            let socket = connect(scope)?;
            Session::new(socket.try_clone()?, socket).send(&Command::new(0, CommandKind::Stop))?;
        }
        _ => return Ok(None),
    }
    Ok(Some(0))
}

pub fn run(arguments: &[OsString]) -> io::Result<i32> {
    if worminal_workspace::cli_schema::lists_masters(arguments) {
        return crate::master_history::display();
    }
    let scope = std::env::var_os("WORMINAL_SHARED_SOCKET_SCOPE").unwrap_or_default();
    let scope = scope.as_os_str().as_bytes();
    let command = arguments
        .get(1)
        .and_then(|value| value.to_str())
        .and_then(Daemon::parse);
    if arguments.len() == 3 && Daemon::Help.matches(&arguments[2]) {
        if let Some(command) = command {
            print!("{}", cli_output::text(reference(command)));
            return Ok(0);
        }
    }
    #[cfg(feature = "heap-profile")]
    crate::heap_profile::enable_for(command)?;
    match command {
        Some(Daemon::SshChild) => return crate::remote_connect::ssh_child(&arguments[2..]),
        Some(Daemon::ConnectMaster) => return crate::remote_connect::run(&arguments[2..]),
        Some(Daemon::InstallRemote) => return crate::remote_install::run(&arguments[2..], false),
        Some(Daemon::UpgradeRemote) => return crate::remote_install::run(&arguments[2..], true),
        Some(Daemon::Update) => return crate::remote_install::update(&arguments[2..]),
        Some(Daemon::Attach) => return attach(scope, &arguments[2..]),
        Some(Daemon::Terminal) => return terminal(scope, &arguments[2..]),
        Some(Daemon::Config) => return crate::config_cli::run(&arguments[2..]),
        Some(Daemon::ListMasters) => return crate::master_history::run(&arguments[2..]),
        Some(Daemon::Recover) => return recover(scope, &arguments[2..]),
        Some(Daemon::DetachMaster | Daemon::CloseMaster) => {
            return master(command.unwrap(), &arguments[2..])
        }
        _ => {}
    }
    if let Some(text) = window_option_help(arguments) {
        println!("{}", cli_output::text(text));
        return Ok(0);
    }
    if worminal_workspace::cli_schema::is_window(arguments) {
        return Err(worminal_workspace::command_host::exec_window_host(
            arguments,
        ));
    }
    if arguments.len() == 2 && command == Some(Daemon::Version) {
        println!(
            "{}",
            cli_output::text(format!("worminald {}", env!("CARGO_PKG_VERSION")))
        );
        return Ok(0);
    }
    if command == Some(Daemon::Api) {
        return crate::api_cli::run(scope, &arguments[2..]);
    }
    if arguments.len() == 2 && command == Some(Daemon::Help) {
        print!("{}", cli_output::text(reference(Daemon::Help)));
        return Ok(0);
    }
    if arguments.len() == 2 {
        if let Some(status) = service_command(scope, command)? {
            return Ok(status);
        }
    }
    if let Some(browser @ (Daemon::NewBrowser | Daemon::SshWebProxy)) = command {
        return browser_command(scope, browser, &arguments[2..]);
    }
    if arguments.len() == 3 {
        let outbound = match command {
            Some(Daemon::Handin) => Some(false),
            Some(Daemon::Handoff) => Some(true),
            _ => None,
        };
        if let Some(outbound) = outbound {
            let token = arguments[2].as_os_str().as_bytes().to_vec();
            let result = request(scope, CommandKind::Transfer { outbound, token });
            if !matches!(&result, Ok(0)) {
                eprintln!(
                    "{}", cli_output::error("Handoff unavailable or rejected; no automatic daemon restart was attempted.")
                );
            }
            return result;
        }
    }
    eprintln!(
        "{}",
        cli_output::error(
            "usage: worminald api COMMAND (run 'worminald api help' for commands)\n\
               worminald attach [--master HOST[:PORT]] [--existing]\n       \
               worminald terminal [--master HOST[:PORT]] | --serve | --bridge | --stop\n\
               worminald --handin NAME | --handoff NAME\n       \
               worminald --new-browser-tab [URL|FILE]\n       \
               worminald --detach-master [HOST] | --close-master HOST\n       \
               worminald [OPTIONS] [PROGRAM ARG...]  (window; run worminald --help)"
        )
    );
    Ok(2)
}
