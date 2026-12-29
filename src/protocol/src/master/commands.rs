use crate::{io, Payload, WIRE_KEY, WIRE_MOUSE, WIRE_PASTE, WIRE_WHEEL};
fn invalid() -> io::Error {
    crate::invalid("Invalid Worp command")
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Input<'a> {
    Key {
        keysym: u32,
        modifiers: u32,
        character: Option<char>,
        numlock: bool,
    },
    /// A report for an application that owns the mouse; `button` is a `crate::input` button code.
    /// Dropped when the live modes request no such report.
    Mouse {
        button: u32,
        column: u32,
        row: u32,
        modifiers: u32,
        action: MouseAction,
    },
    /// One chunk of at most `MAX_PASTE_BYTES` that never separates CR from a following LF:
    /// filtered, and bracketed at `begin`/`end` when the application asks for bracketed paste.
    Paste {
        bytes: &'a [u8],
        begin: bool,
        end: bool,
    },
    /// Wheel notches: mouse reports for an application owning the mouse (unless Shift is held),
    /// arrow keys on an alternate screen with alternate scroll, otherwise `lines` of history.
    Wheel {
        up: bool,
        notches: u32,
        lines: u32,
        column: u32,
        row: u32,
        modifiers: u32,
    },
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
pub fn input(kind: u32, body: &[u8]) -> io::Result<Input<'_>> {
    let kind = match kind {
        WIRE_KEY => {
            let [keysym, modifiers, character, numlock] = integers(body)?;
            Input::Key {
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
            let [button, column, row, modifiers, action] = integers(body)?;
            Input::Mouse {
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
            let mut fields = Payload::new(body);
            let flags = fields.u32()?;
            if flags > 3 {
                return Err(invalid());
            }
            Input::Paste {
                bytes: &body[4..],
                begin: flags & 1 != 0,
                end: flags & 2 != 0,
            }
        }
        WIRE_WHEEL => {
            let [up, notches, lines, column, row, modifiers] = integers(body)?;
            Input::Wheel {
                up: boolean(up)?,
                notches,
                lines,
                column,
                row,
                modifiers,
            }
        }
        _ => return Err(invalid()),
    };
    match kind {
        Input::Paste { bytes, .. } if bytes.len() > crate::input::MAX_PASTE_BYTES => Err(invalid()),
        Input::Wheel { lines, notches, .. }
            if lines > i32::MAX as u32 || notches > crate::input::MAX_WHEEL_NOTCHES =>
        {
            Err(invalid())
        }
        _ => Ok(kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_borrows_paste_and_rejects_invalid_fields() {
        let body = b"\0\0\0\x03paste";
        let Input::Paste {
            bytes,
            begin: true,
            end: true,
        } = input(WIRE_PASTE, body).unwrap()
        else {
            panic!()
        };
        assert!(core::ptr::eq(bytes, &body[4..]));
        assert!(input(WIRE_PASTE, &4u32.to_be_bytes()).is_err());
        assert!(input(WIRE_MOUSE, &[0; 19]).is_err());
        assert!(input(WIRE_KEY, &[0; 17]).is_err());
        assert!(input(WIRE_WHEEL, &[0xff; 24]).is_err());
    }
}
