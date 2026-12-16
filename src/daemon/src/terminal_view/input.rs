//! Translate outer terminal events and keep ordinary VT input and bracketed paste byte-exact. Workspace hotkeys are
//! exactly the graphical frontend's (`tab_controls::shortcut`); keys the outer terminal cannot distinguish without
//! the Kitty keyboard protocol, such as Ctrl+Shift+Q, reach the shell as their legacy bytes.
use worminal_protocol::input::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_SUPER};
use worminal_protocol::worp::commands::CommandKind;
use worminal_workspace::tab_controls::{self, Action as TabAction};

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

pub(super) enum Action {
    Bytes(Vec<u8>),
    Tab(TabAction),
    /// Shift+PageUp or Shift+PageDown: scroll history by a page.
    Page(bool),
    Pointer(Pointer),
    Key(CommandKind),
}

pub(super) struct Pointer {
    pub code: u32,
    pub column: u32,
    pub row: u32,
    pub release: bool,
}

#[derive(Default)]
pub(super) struct Input {
    paste: Option<usize>,
    escape: Vec<u8>,
}

impl Input {
    pub fn pending(&self) -> bool {
        !self.escape.is_empty()
    }

    pub fn flush_escape(&mut self) -> Action {
        Action::Bytes(std::mem::take(&mut self.escape))
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut bytes = Vec::new();
        for &byte in input {
            if let Some(matched) = self.paste {
                bytes.push(byte);
                let next = if byte == PASTE_END[matched] {
                    matched + 1
                } else {
                    usize::from(byte == PASTE_END[0])
                };
                self.paste = (next != PASTE_END.len()).then_some(next);
                continue;
            }

            if self.pending() {
                if byte != 0x1b {
                    self.escape.push(byte);
                    // Alt+digit arrives as ESC and the digit; any other ESC pair belongs to the application.
                    if let [0x1b, digit @ b'0'..=b'9'] = self.escape[..] {
                        if let Some(action) = tab_controls::shortcut(char::from(digit), MOD_ALT) {
                            self.escape.clear();
                            append(&mut actions, &mut bytes, Action::Tab(action));
                            continue;
                        }
                    }
                    if self.escape == PASTE_START {
                        self.paste = Some(0);
                    } else if self.escape == b"\x1b["
                        || (self.escape.starts_with(b"\x1b[")
                            && (0x20..=0x3f).contains(&byte)
                            && self.escape.len() < 64)
                    {
                        continue;
                    } else if let Some(action) = csi(&self.escape) {
                        append(&mut actions, &mut bytes, action);
                        self.escape.clear();
                        continue;
                    }
                    bytes.append(&mut self.escape);
                    continue;
                }
                bytes.append(&mut self.escape);
            }

            if byte == 0x1b {
                self.escape.push(byte);
                continue;
            }
            match byte {
                1..=26 => {
                    let action = tab_controls::shortcut(char::from(byte | 0x60), MOD_CONTROL);
                    if let Some(action) = action {
                        append(&mut actions, &mut bytes, Action::Tab(action));
                    } else {
                        bytes.push(byte);
                    }
                }
                _ => bytes.push(byte),
            }
        }
        if !bytes.is_empty() {
            actions.push(Action::Bytes(bytes));
        }
        actions
    }
}

fn append(actions: &mut Vec<Action>, bytes: &mut Vec<u8>, action: Action) {
    if !bytes.is_empty() {
        actions.push(Action::Bytes(std::mem::take(bytes)));
    }
    actions.push(action);
}

fn csi(bytes: &[u8]) -> Option<Action> {
    let (last, body) = bytes.strip_prefix(b"\x1b[")?.split_last()?;
    let body = std::str::from_utf8(body).ok()?;
    let mut params = body
        .trim_start_matches('<')
        .split(';')
        .map(str::parse::<u32>);
    let first = params.next()?.ok()?;
    let second = params.next().transpose().ok()?;
    let third = params.next().transpose().ok()?;
    if params.next().is_some() {
        return None;
    }
    match *last {
        b'M' | b'm' if body.starts_with('<') => Some(Action::Pointer(Pointer {
            code: first,
            column: second?.checked_sub(1)?,
            row: third?.checked_sub(1)?,
            release: *last == b'm',
        })),
        b'u' if third.is_none() => key(first, second.unwrap_or(1)),
        b'~' if first == 27 => key(third?, second?),
        b'~' if matches!(first, 5 | 6) && second == Some(2) && third.is_none() => {
            Some(Action::Page(first == 5))
        }
        b'Z' if first == 1 && second.is_some() => key(9, second?),
        _ => None,
    }
}

fn key(code: u32, parameter: u32) -> Option<Action> {
    let flags = parameter.checked_sub(1)?;
    let modifiers = ((flags & 1) * MOD_SHIFT)
        | (((flags >> 1) & 1) * MOD_ALT)
        | (((flags >> 2) & 1) * MOD_CONTROL)
        | (((flags >> 3) & 1) * MOD_SUPER);
    // Caps Lock and Num Lock do not change which workspace shortcut was pressed.
    if flags & !(0x0f | 64 | 128) == 0 {
        if let Some(action) =
            char::from_u32(code).and_then(|key| tab_controls::shortcut(key, modifiers))
        {
            return Some(Action::Tab(action));
        }
    }
    if code == 27 && modifiers & !MOD_ALT == 0 {
        // The engine's key table has no Escape entry, so Kitty's `CSI 27 u` would be dropped as a keysym.
        let alt = (modifiers & MOD_ALT != 0).then_some(0x1b);
        return Some(Action::Bytes(alt.into_iter().chain([0x1b]).collect()));
    }
    let character = char::from_u32(code)?;
    let keysym = match code {
        9 => 0xff09,
        13 => 0xff0d,
        27 => 0xff1b,
        127 => 0xff08,
        32..=126 | 160..=255 => code,
        _ if !character.is_control() && !(57344..=63743).contains(&code) => 0x0100_0000 | code,
        _ => return None,
    };
    Some(Action::Key(CommandKind::Key {
        keysym,
        character: (!character.is_control()).then_some(character),
        modifiers,
        numlock: true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_escape_reaches_the_shell_as_an_escape_byte() {
        let mut input = Input::default();
        assert!(matches!(&input.feed(b"\x1b[27u")[..], [Action::Bytes(bytes)] if bytes == b"\x1b"));
        assert!(
            matches!(&input.feed(b"\x1b[27;3u")[..], [Action::Bytes(bytes)] if bytes == b"\x1b\x1b")
        );
    }

    #[test]
    fn alt_digits_and_ctrl_tab_switch_tabs_while_other_escapes_reach_the_shell() {
        let mut input = Input::default();
        let actions = input.feed(b"a\x1b3\x1b[9;5ub");
        assert!(matches!(
            actions.as_slice(),
            [
                Action::Bytes(first),
                Action::Tab(TabAction::Select(tab_controls::Position::Index(2))),
                Action::Tab(TabAction::Cycle { previous: false, tinted_only: false }),
                Action::Bytes(last),
            ] if first == b"a" && last == b"b"
        ));
        // Alt+x is an application key.
        let actions = input.feed(b"\x1bx");
        assert!(matches!(actions.as_slice(), [Action::Bytes(bytes)] if bytes == b"\x1bx"));
    }

    #[test]
    fn graphical_hotkeys_decode_while_their_legacy_bytes_stay_application_keys() {
        let mut input = Input::default();
        // Kitty Ctrl+Shift+T, Ctrl+Shift+Q and Ctrl+0, then xterm Shift+PageUp.
        let actions = input.feed(b"\x1b[116;6u\x1b[113;6u\x1b[48;5u\x1b[5;2~");
        assert!(matches!(
            actions.as_slice(),
            [
                Action::Tab(TabAction::New { terminal: true }),
                Action::Tab(TabAction::Leave),
                Action::Tab(TabAction::Select(tab_controls::Position::Index(9))),
                Action::Page(true),
            ]
        ));
        // Legacy Ctrl+Q and Ctrl+] cannot carry Shift or a workspace meaning, so the shell receives them.
        let actions = input.feed(b"\x11\x1d");
        assert!(matches!(actions.as_slice(), [Action::Bytes(bytes)] if bytes == b"\x11\x1d"));
    }
}
