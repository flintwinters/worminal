//! Compatibility binding from canonical Worp commands to installed v2 peers.
use super::{commands::*, launch::Launch, v2, Request};
use crate::*;
use std::io;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid Worp command")
}
fn pair(bytes: &[u8]) -> io::Result<(u32, u32)> {
    let mut fields = Payload::new(bytes);
    let a = fields.u32()?;
    let b = fields.u32()?;
    fields.finish()?;
    Ok((a, b))
}
fn integer(bytes: &[u8]) -> io::Result<u32> {
    let mut fields = Payload::new(bytes);
    let value = fields.u32()?;
    fields.finish()?;
    Ok(value)
}
fn boolean(value: u32) -> io::Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid()),
    }
}
fn integers<const N: usize>(bytes: &[u8]) -> io::Result<[u32; N]> {
    let mut fields = Payload::new(bytes);
    let mut values = [0; N];
    for value in &mut values {
        *value = fields.u32()?;
    }
    fields.finish()?;
    Ok(values)
}
fn input(packet: &Packet) -> io::Result<CommandKind> {
    let kind = match packet.kind {
        WIRE_KEY => {
            let [keysym, modifiers, character, numlock] = integers(&packet.body)?;
            CommandKind::Key {
                keysym,
                modifiers,
                character: match character {
                    0 => None,
                    value => Some(char::from_u32(value).ok_or_else(invalid)?),
                },
                numlock: boolean(numlock)?,
            }
        }
        WIRE_MOUSE => {
            let [button, column, row, modifiers, action] = integers(&packet.body)?;
            CommandKind::Mouse {
                button,
                column,
                row,
                modifiers,
                action: match action {
                    0 => MouseAction::Press,
                    1 => MouseAction::Release,
                    2 => MouseAction::Motion,
                    _ => return Err(invalid()),
                },
            }
        }
        WIRE_PASTE => {
            let mut fields = Payload::new(&packet.body);
            let flags = fields.u32()?;
            if flags > 3 {
                return Err(invalid());
            }
            CommandKind::Paste {
                bytes: packet.body[4..].to_vec(),
                begin: flags & 1 != 0,
                end: flags & 2 != 0,
            }
        }
        _ => {
            let [up, notches, lines, column, row, modifiers] = integers(&packet.body)?;
            CommandKind::Wheel {
                up: boolean(up)?,
                notches,
                lines,
                column,
                row,
                modifiers,
            }
        }
    };
    Ok(kind)
}
fn string(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut fields = Payload::new(bytes);
    let value = fields.string()?.split(|b| *b == 0).next().unwrap().to_vec();
    fields.finish()?;
    Ok(value)
}

#[expect(
    clippy::too_many_lines,
    reason = "exhaustive legacy wire binding table"
)]
pub fn decode(packet: Packet) -> io::Result<Option<Command>> {
    let tab = packet.tab;
    if packet.kind == WIRE_WORP && packet.body.starts_with(&WORP_OPEN_DETACHED.to_be_bytes()) {
        return Ok(Some(Command::new(
            tab,
            CommandKind::Open {
                launch: Launch::decode(&packet.body[4..])?,
                mode: OpenMode::Detached,
            },
        )));
    }
    let kind = match packet.kind {
        WIRE_WORP => match v2::decode_request(&packet)? {
            Request::OpenTerminal { options } => CommandKind::Open {
                launch: Launch::from_options(&options),
                mode: OpenMode::Detached,
            },
            Request::OpenBrowser { url } => CommandKind::Browser {
                url: url.into_bytes(),
                subscribe: false,
            },
            Request::Input { bytes, .. } => CommandKind::Input {
                bytes,
                control: Control::Preserve,
            },
            Request::Close { .. } => CommandKind::Close { receipt: true },
            request => CommandKind::Call(request),
        },
        WIRE_HELLO | WIRE_NEW => CommandKind::Open {
            launch: Launch::decode(&packet.body)?,
            mode: if packet.kind == WIRE_HELLO {
                OpenMode::ReuseRestored
            } else {
                OpenMode::Subscribe
            },
        },
        WIRE_INPUT => CommandKind::Input {
            bytes: packet.body,
            control: Control::Acquire,
        },
        WIRE_FOCUS | WIRE_RESIZE | WIRE_PANE => {
            let (columns, rows) = pair(&packet.body)?;
            match packet.kind {
                WIRE_FOCUS => CommandKind::Focus { columns, rows },
                WIRE_PANE => CommandKind::Pane { columns, rows },
                _ => CommandKind::Resize { columns, rows },
            }
        }
        WIRE_CLOSE => CommandKind::Close { receipt: false },
        WIRE_KEY | WIRE_MOUSE | WIRE_PASTE | WIRE_WHEEL => input(&packet)?,
        WIRE_SCROLL => {
            let (direction, amount) = pair(&packet.body)?;
            if direction > 1 {
                return Err(invalid());
            }
            CommandKind::Scroll {
                up: direction != 0,
                amount,
            }
        }
        WIRE_CONTROL => CommandKind::Control(match integer(&packet.body)? {
            0 => ControlAction::TogglePrinter,
            1 => ControlAction::PrintScreen,
            2 => ControlAction::Break,
            3 => ControlAction::StopShortcut,
            _ => return Err(invalid()),
        }),
        WIRE_FOCUS_STATE => CommandKind::FocusState(match integer(&packet.body)? {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        }),
        WIRE_SELECT_ALL => {
            let (generation, operation) = pair(&packet.body)?;
            CommandKind::Selection {
                generation,
                operation: match operation {
                    0 => SelectionOperation::Start,
                    1 => SelectionOperation::Next,
                    2 => SelectionOperation::Cancel,
                    _ => return Err(invalid()),
                },
            }
        }
        WIRE_BROWSER => CommandKind::Browser {
            url: string(&packet.body)?,
            subscribe: true,
        },
        WIRE_BROWSER_NAVIGATE => CommandKind::Navigate(string(&packet.body)?),
        WIRE_BROWSER_REPLACE => CommandKind::ReplaceBrowser(string(&packet.body)?),
        WIRE_MOVE => CommandKind::Move {
            position: integer(&packet.body)?,
        },
        WIRE_EXPAND_DIRECTORY => {
            let mut fields = Payload::new(&packet.body);
            let expanded = match fields.u32()? {
                0 => false,
                1 => true,
                _ => return Err(invalid()),
            };
            let path = fields.string()?.to_vec();
            fields.finish()?;
            CommandKind::ExpandDirectory { path, expanded }
        }
        WIRE_BROWSE_DIRECTORY => CommandKind::BrowseDirectory(string(&packet.body)?),
        WIRE_ATTACH => CommandKind::Subscribe,
        WIRE_RELEASE => CommandKind::Release,
        WIRE_ATTENTION => CommandKind::Attention(if packet.body.is_empty() {
            ATTENTION_DONE
        } else {
            integer(&packet.body)?
        }),
        WIRE_CAPABILITIES => CommandKind::Capabilities(integer(&packet.body)?),
        WIRE_MASTER => {
            let mut fields = Payload::new(&packet.body);
            let operation = match fields.u32()? {
                0 => MasterOperation::Attach,
                1 => MasterOperation::AttachQuietly,
                2 => MasterOperation::Detach,
                3 => MasterOperation::Close,
                _ => return Err(invalid()),
            };
            let host = fields.string()?.to_vec();
            // The rest, when present, is the launch of a terminal to open on an attached master.
            let launch = (!fields.is_empty())
                .then(|| Launch::decode(&packet.body[8 + host.len()..]).map(Box::new))
                .transpose()?;
            CommandKind::Master {
                operation,
                host,
                launch,
            }
        }
        WIRE_SERVICE_INFO => CommandKind::ServiceInfo,
        WIRE_RECOVER_TABS => CommandKind::RecoverTabs(u64::from_be_bytes(
            packet.body.as_slice().try_into().map_err(|_| invalid())?,
        )),
        WIRE_STOP => CommandKind::Stop,
        WIRE_HANDIN | WIRE_HANDOFF => CommandKind::Transfer {
            outbound: packet.kind == WIRE_HANDOFF,
            token: string(&packet.body)?,
        },
        _ => return Ok(None),
    };
    // Bounds matter on every decoded command, not only the input kinds: a wheel's notches multiply
    // the bytes it produces and an oversized scroll or terminal size would reach the engine.
    let command = Command { tab, kind };
    command.validate()?;
    Ok(Some(command))
}

#[expect(
    clippy::too_many_lines,
    reason = "exhaustive legacy wire binding table"
)]
pub fn encode(command: &Command) -> io::Result<Packet> {
    command.validate()?;
    let mut body = Buffer::default();
    let kind = match &command.kind {
        CommandKind::Call(request) => return v2::encode_request(request),
        CommandKind::Master {
            operation,
            host,
            launch,
        } => {
            body.put_u32(*operation as u32)?;
            body.put_string(host)?;
            if let Some(launch) = launch {
                body.put_bytes(&launch.encode()?)?;
            }
            WIRE_MASTER
        }
        CommandKind::Input {
            bytes,
            control: Control::Preserve,
        } => {
            return v2::encode_request(&Request::Input {
                tab: command.tab,
                bytes: bytes.clone(),
            })
        }
        CommandKind::Close { receipt: true } => {
            return v2::encode_request(&Request::Close { tab: command.tab })
        }
        CommandKind::Open { launch, mode } => {
            if *mode == OpenMode::Detached {
                body.put_u32(WORP_OPEN_DETACHED)?;
                body.put_bytes(&launch.encode()?)?;
                return Ok(Packet {
                    kind: WIRE_WORP,
                    tab: command.tab,
                    body: body.into_bytes(),
                });
            }
            body.put_bytes(&launch.encode()?)?;
            if *mode == OpenMode::ReuseRestored {
                WIRE_HELLO
            } else {
                WIRE_NEW
            }
        }
        CommandKind::Input { bytes, .. } => {
            body.put_bytes(bytes)?;
            WIRE_INPUT
        }
        CommandKind::Focus { columns, rows }
        | CommandKind::Resize { columns, rows }
        | CommandKind::Pane { columns, rows } => {
            body.put_u32(*columns)?;
            body.put_u32(*rows)?;
            match command.kind {
                CommandKind::Focus { .. } => WIRE_FOCUS,
                CommandKind::Pane { .. } => WIRE_PANE,
                _ => WIRE_RESIZE,
            }
        }
        CommandKind::Close { .. } => WIRE_CLOSE,
        CommandKind::Scroll { up, amount } => {
            body.put_u32(u32::from(*up))?;
            body.put_u32(*amount)?;
            WIRE_SCROLL
        }
        CommandKind::Key {
            keysym,
            modifiers,
            character,
            numlock,
        } => {
            for value in [
                *keysym,
                *modifiers,
                character.map_or(0, u32::from),
                u32::from(*numlock),
            ] {
                body.put_u32(value)?;
            }
            WIRE_KEY
        }
        CommandKind::Mouse {
            button,
            column,
            row,
            modifiers,
            action,
        } => {
            let action = match action {
                MouseAction::Press => 0,
                MouseAction::Release => 1,
                MouseAction::Motion => 2,
            };
            for value in [*button, *column, *row, *modifiers, action] {
                body.put_u32(value)?;
            }
            WIRE_MOUSE
        }
        CommandKind::Paste { bytes, begin, end } => {
            body.put_u32(u32::from(*begin) | u32::from(*end) << 1)?;
            body.put_bytes(bytes)?;
            WIRE_PASTE
        }
        CommandKind::Wheel {
            up,
            notches,
            lines,
            column,
            row,
            modifiers,
        } => {
            for value in [u32::from(*up), *notches, *lines, *column, *row, *modifiers] {
                body.put_u32(value)?;
            }
            WIRE_WHEEL
        }
        CommandKind::Control(action) => {
            body.put_u32(match action {
                ControlAction::TogglePrinter => 0,
                ControlAction::PrintScreen => 1,
                ControlAction::Break => 2,
                ControlAction::StopShortcut => 3,
            })?;
            WIRE_CONTROL
        }
        CommandKind::FocusState(focused) => {
            body.put_u32(u32::from(*focused))?;
            WIRE_FOCUS_STATE
        }
        CommandKind::Selection {
            generation,
            operation,
        } => {
            body.put_u32(*generation)?;
            body.put_u32(match operation {
                SelectionOperation::Start => 0,
                SelectionOperation::Next => 1,
                SelectionOperation::Cancel => 2,
            })?;
            WIRE_SELECT_ALL
        }
        CommandKind::Browser {
            url,
            subscribe: true,
        } => {
            body.put_string(url)?;
            WIRE_BROWSER
        }
        CommandKind::Browser {
            url,
            subscribe: false,
        } => {
            return v2::encode_request(&Request::OpenBrowser {
                url: String::from_utf8(url.clone()).map_err(|_| invalid())?,
            })
        }
        CommandKind::Navigate(url) => {
            body.put_string(url)?;
            WIRE_BROWSER_NAVIGATE
        }
        CommandKind::ReplaceBrowser(url) => {
            body.put_string(url)?;
            WIRE_BROWSER_REPLACE
        }
        CommandKind::Move { position } => {
            body.put_u32(*position)?;
            WIRE_MOVE
        }
        CommandKind::ExpandDirectory { path, expanded } => {
            body.put_u32(u32::from(*expanded))?;
            body.put_string(path)?;
            WIRE_EXPAND_DIRECTORY
        }
        CommandKind::BrowseDirectory(path) => {
            body.put_string(path)?;
            WIRE_BROWSE_DIRECTORY
        }
        CommandKind::Subscribe => WIRE_ATTACH,
        CommandKind::Release => WIRE_RELEASE,
        CommandKind::Attention(severity) => {
            body.put_u32(*severity)?;
            WIRE_ATTENTION
        }
        CommandKind::Capabilities(features) => {
            body.put_u32(*features)?;
            WIRE_CAPABILITIES
        }
        CommandKind::ServiceInfo => WIRE_SERVICE_INFO,
        CommandKind::RecoverTabs(id) => {
            body.put_bytes(&id.to_be_bytes())?;
            WIRE_RECOVER_TABS
        }
        CommandKind::Stop => WIRE_STOP,
        CommandKind::Transfer { outbound, token } => {
            body.put_string(token)?;
            if *outbound {
                WIRE_HANDOFF
            } else {
                WIRE_HANDIN
            }
        }
    };
    Ok(Packet {
        kind,
        tab: command.tab,
        body: body.into_bytes(),
    })
}
