//! Lightweight native application entrypoint; graphics load only for a new local owner.
#[path = "native.rs"]
mod native;
use std::{
    ffi::OsString,
    io,
    os::{linux::net::SocketAddrExt, unix::net::SocketAddr},
    process::ExitCode,
};
use worminal_workspace::{broker::Forward, cli_schema::Window};

fn forward(args: &[OsString], candidate: bool) -> io::Result<Forward> {
    let key = worminal_workspace::broker::display_key(candidate);
    let hash = native::hash(&key)?;
    let name = format!(
        "{}-{}-{}",
        if candidate {
            "worminal-rust-ui"
        } else {
            "worminal-preview-ui"
        },
        native::uid(),
        std::str::from_utf8(&hash[..48]).unwrap()
    );
    let address = SocketAddr::from_abstract_name(name.as_bytes())?;
    let request = worminal_workspace::broker::Request::capture(args.to_vec())?;
    worminal_workspace::broker::forward(&address, &request)
}

fn run(candidate: bool) -> io::Result<()> {
    worminal_workspace::trace::timing("main");
    let args: Vec<_> = std::env::args_os().collect();
    // Only window commands run here; the daemon owns every other command.
    if !worminal_workspace::ssh::is_askpass(&args) {
        worminal_workspace::command_host::proxy_to_daemon(&args)?;
    }
    let bookmark = worminal_workspace::broker::is_bookmark(&args)?;
    let option = args
        .get(1)
        .and_then(|value| value.to_str())
        .and_then(Window::parse);
    let replacing = args.len() == 3 && option == Some(Window::ReplaceOwner);
    let listener = if replacing || worminal_workspace::ssh::is_askpass(&args) {
        None
    } else {
        let outcome = forward(&args, candidate);
        worminal_workspace::trace::timing("broker");
        match outcome? {
            Forward::Complete => return Ok(()),
            Forward::Owner(_) if bookmark => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "No connected GUI owner",
                ));
            }
            Forward::Owner(listener) => Some(listener),
        }
    };
    native::enter(args, listener, candidate)
}

pub fn main(candidate: bool) -> ExitCode {
    match run(candidate) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", worminal_workspace::cli_output::error(&error));
            ExitCode::from(if error.kind() == io::ErrorKind::InvalidInput {
                2
            } else {
                1
            })
        }
    }
}
