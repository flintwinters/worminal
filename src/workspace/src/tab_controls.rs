//! Workspace hotkeys shared by graphical and terminal presentations: both decode keys through `shortcut`, so a
//! terminal view nested in a graphical window has the same keys, and the outer window takes any it also handles.
use worminal_protocol::input::{MOD_ALT, MOD_CONTROL, MOD_SHIFT};

#[derive(Clone, Copy)]
pub enum Action {
    /// Ctrl+T opens a tab like the active one; Ctrl+Shift+T (`terminal`) always opens a shell.
    New {
        terminal: bool,
    },
    Close,
    Bookmark,
    /// Ctrl+Shift+Q leaves this view and keeps its shells running.
    Leave,
    /// Select a tab by digit (Ctrl or Alt with 0..9).
    Select(Position),
    Cycle {
        previous: bool,
        tinted_only: bool,
    },
}

/// The tab a digit key names: 1..8 by position, 9 the last tab and 0 the tenth. Positions past the end
/// select the last tab, so the rule holds however many tabs are open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Position {
    Index(usize),
    Last,
}

impl Position {
    pub fn digit(digit: char) -> Option<Self> {
        match digit {
            '1'..='8' => Some(Self::Index(usize::from(digit as u8 - b'1'))),
            '9' => Some(Self::Last),
            '0' => Some(Self::Index(9)),
            _ => None,
        }
    }

    pub fn resolve(self, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        Some(match self {
            Self::Index(index) => index.min(last),
            Self::Last => last,
        })
    }
}

pub fn shortcut(key: char, modifiers: u32) -> Option<Action> {
    let shift = modifiers & MOD_SHIFT != 0;
    match (key.to_ascii_lowercase(), modifiers & !MOD_SHIFT) {
        ('t', MOD_CONTROL) => Some(Action::New { terminal: shift }),
        ('w', MOD_CONTROL) => Some(Action::Close),
        ('d', MOD_CONTROL) if shift => Some(Action::Bookmark),
        ('q', MOD_CONTROL) if shift => Some(Action::Leave),
        // `|` alternates here: Ctrl+Tab visits every tab and Alt+Tab only tabs with unread activity.
        ('\t', MOD_CONTROL | MOD_ALT) => Some(Action::Cycle {
            previous: shift,
            tinted_only: modifiers & MOD_ALT != 0,
        }),
        (digit, MOD_CONTROL | MOD_ALT) if !shift => Position::digit(digit).map(Action::Select),
        _ => None,
    }
}

pub fn wheel_cycles(modifiers: u32, over_tab_bar: bool) -> bool {
    over_tab_bar || modifiers & MOD_CONTROL != 0
}

pub fn cycle(
    current: usize,
    count: usize,
    previous: bool,
    mut eligible: impl FnMut(usize) -> bool,
) -> Option<usize> {
    (1..count)
        .map(|step| (current + if previous { count - step } else { step }) % count)
        .find(|&index| eligible(index))
}

/// The daemon expects the destination index after removing the moved tab.
pub fn move_position(from: usize, to: usize, after: bool) -> u32 {
    (to + usize::from(after) - usize::from(from < to)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_tab_cycles_every_tab_and_alt_tab_only_tinted_ones() {
        assert!(matches!(
            shortcut('\t', MOD_CONTROL),
            Some(Action::Cycle {
                previous: false,
                tinted_only: false
            })
        ));
        assert!(matches!(
            shortcut('\t', MOD_CONTROL | MOD_SHIFT),
            Some(Action::Cycle {
                previous: true,
                tinted_only: false
            })
        ));
        assert!(matches!(
            shortcut('\t', MOD_ALT),
            Some(Action::Cycle {
                previous: false,
                tinted_only: true
            })
        ));
    }

    #[test]
    fn alt_digits_select_tabs_by_position() {
        assert!(matches!(
            shortcut('1', MOD_ALT),
            Some(Action::Select(Position::Index(0)))
        ));
        assert!(matches!(
            shortcut('9', MOD_ALT),
            Some(Action::Select(Position::Last))
        ));
        assert!(matches!(
            shortcut('0', MOD_CONTROL),
            Some(Action::Select(Position::Index(9)))
        ));
        assert!(shortcut('1', MOD_ALT | MOD_SHIFT).is_none());
        assert!(shortcut('1', MOD_CONTROL | MOD_ALT).is_none());
    }

    #[test]
    fn shift_distinguishes_a_new_shell_and_leaving_from_application_keys() {
        assert!(matches!(
            shortcut('t', MOD_CONTROL),
            Some(Action::New { terminal: false })
        ));
        assert!(matches!(
            shortcut('T', MOD_CONTROL | MOD_SHIFT),
            Some(Action::New { terminal: true })
        ));
        assert!(matches!(
            shortcut('w', MOD_CONTROL | MOD_SHIFT),
            Some(Action::Close)
        ));
        assert!(matches!(
            shortcut('q', MOD_CONTROL | MOD_SHIFT),
            Some(Action::Leave)
        ));
        // Ctrl+Q (XON) and Ctrl+D (EOF) belong to the shell.
        assert!(shortcut('q', MOD_CONTROL).is_none());
        assert!(shortcut('d', MOD_CONTROL).is_none());
    }

    /// Regression: 9a1a285 mapped Alt+9 to the ninth tab, shadowing the long-standing "9 is the last tab".
    #[test]
    fn nine_selects_the_last_tab_and_positions_clamp() {
        let last = Position::digit('9').unwrap();
        assert_eq!(last.resolve(3), Some(2));
        assert_eq!(last.resolve(12), Some(11));
        assert_eq!(Position::digit('5').unwrap().resolve(3), Some(2));
        assert_eq!(Position::digit('0').unwrap().resolve(12), Some(9));
        assert_eq!(Position::digit('1').unwrap().resolve(0), None);
    }
}
