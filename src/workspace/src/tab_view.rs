//! Shared tab chrome. Adapters map palette indices, text metrics, and pointer coordinates.
use worminal_protocol::{
    cell::{COLOR_DEFAULT_BACKGROUND as BG, COLOR_DEFAULT_FOREGROUND as FG, COLOR_TRUECOLOR},
    cell::{MODE_BACKGROUND_JOB, MODE_BUSY},
    worp::events::{split_directory_field, tab_label, TabRecord},
    ATTENTION_DONE, ATTENTION_HELP,
};

/// Keep pinned tabs first while preserving the daemon order inside each group.
pub fn pins_first<T>(tabs: &mut [T], mut pinned: impl FnMut(&T) -> bool) {
    tabs.sort_by_key(|tab| !pinned(tab));
}

pub const SSH: u32 = 5;
pub const BUSY: u32 = 8;

#[derive(Clone, Default)]
pub struct Tab {
    pub id: u32,
    pub label: String,
    pub browser: bool,
    pub proxy: bool,
    pub shortcut: bool,
    /// Shown by a daemon on another host.
    pub remote: bool,
    /// An SSH client is in the terminal's foreground.
    pub ssh: bool,
    /// A task in the terminal is reporting progress.
    pub busy: bool,
    pub background_job: bool,
    /// A bookmark can be made of this tab: a terminal with a known directory, or a web page.
    pub starrable: bool,
    /// The tab is bookmarked.
    pub starred: bool,
}
#[derive(Clone, Copy)]
pub struct Style {
    pub foreground: u32,
    pub background: Option<u32>,
}

pub fn terminal_label(directory: &[u8], ssh_user: Option<&[u8]>) -> String {
    String::from_utf8_lossy(&tab_label(directory, ssh_user))
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

impl Tab {
    pub fn terminal(record: &TabRecord) -> Self {
        let (directory, ssh_user) = split_directory_field(&record.directory);
        Self {
            id: record.id,
            label: terminal_label(directory, ssh_user),
            remote: !record.host.is_empty(),
            ssh: ssh_user.is_some(),
            busy: record.mode & MODE_BUSY != 0,
            background_job: record.mode & MODE_BACKGROUND_JOB != 0,
            ..Self::default()
        }
    }

    pub fn tinted(&self, severity: u32) -> bool {
        self.style(false, severity).background.is_some()
    }

    pub fn style(&self, selected: bool, severity: u32) -> Style {
        let proxy = self.proxy.then_some(COLOR_TRUECOLOR | 0xfe8019);
        if self.shortcut {
            let alert = (severity > 0).then(|| severity_color(severity));
            return Style {
                foreground: 3,
                background: if selected || alert == Some(3) {
                    Some(BUSY)
                } else {
                    alert.or_else(|| (self.busy || self.background_job).then_some(BUSY))
                },
            };
        }
        if selected {
            return Style {
                background: Some(FG),
                foreground: proxy.unwrap_or(if self.ssh { SSH } else { BG }),
            };
        }
        if severity > 0 {
            return Style {
                background: Some(severity_color(severity)),
                foreground: BG,
            };
        }
        let background = if self.background_job {
            Some(6)
        } else {
            self.busy.then_some(BUSY)
        };
        let foreground = proxy.unwrap_or(if self.background_job {
            BG
        } else if self.ssh {
            SSH
        } else if self.browser {
            1
        } else if self.remote {
            2
        } else {
            7
        });
        Style {
            foreground,
            background,
        }
    }
}

/// The color that identifies a tab group, derived from its name: an FNV-1a hash picks the hue, so equal names
/// always agree across windows and hosts. Returns sRGB components in 0..=1; `None` for an unnamed tab.
pub fn group_color(label: &str) -> Option<[f64; 3]> {
    if label.is_empty() {
        return None;
    }
    let hash = label.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    let hue = (hash % 360) as f64 / 60.0;
    // HSV with full saturation and value; the strip blends it toward the background.
    let channel = |n: f64| {
        let k = (n + hue) % 6.0;
        1.0 - k.min(4.0 - k).clamp(0.0, 1.0)
    };
    Some([channel(5.0), channel(3.0), channel(1.0)])
}

/// Palette color of an alert, green when finished, yellow when help is needed, or red on failure.
pub fn severity_color(severity: u32) -> u32 {
    match severity {
        ATTENTION_DONE => 2,
        ATTENTION_HELP => 3,
        _ => 1,
    }
}

extern "C" {
    fn wcwidth(character: libc::wchar_t) -> libc::c_int;
}

fn cell_width(character: char) -> usize {
    // This also supports GTK processes with a different LC_CTYPE from their SSH shell.
    let width = unsafe { wcwidth(character as libc::wchar_t) };
    usize::try_from(width).unwrap_or(character.len_utf8())
}

pub const STAR_CELLS: usize = 2;

impl Tab {
    fn caption(&self) -> &str {
        if self.label.is_empty() {
            "Shell"
        } else {
            &self.label
        }
    }

    /// Whether this tab continues the group `previous` belongs to: the same non-empty name on the same host.
    pub fn continues(&self, previous: &Tab) -> bool {
        !self.label.is_empty() && self.label == previous.label && self.remote == previous.remote
    }

    pub fn label_column(&self) -> usize {
        1 + usize::from(self.starrable) * STAR_CELLS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub index: usize,
    pub row: usize,
    pub column: usize,
    pub width: usize,
    label_bytes: usize,
    /// A collapsed group member: a `|` cell and a space standing for the tab.
    collapsed: bool,
}

impl Placement {
    fn shows_star(self, tab: &Tab) -> bool {
        tab.starrable && self.width > STAR_CELLS
    }

    /// Text runs in character-cell coordinates relative to the tab.
    pub fn text(self, tab: &Tab) -> impl Iterator<Item = (usize, &str)> {
        if self.collapsed {
            return vec![(0, COLLAPSED)].into_iter();
        }
        let star = if tab.starred { "★" } else { "☆" };
        [
            self.shows_star(tab).then_some((1, star)),
            (self.label_bytes != 0)
                .then_some((tab.label_column(), &tab.caption()[..self.label_bytes])),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .into_iter()
    }
}

pub struct Strip {
    pub tabs: Vec<Placement>,
    pub rows: usize,
}

impl Strip {
    pub fn hit(&self, column: usize, row: usize, entries: &[Tab]) -> Option<(u32, bool)> {
        let place = self.tabs.iter().find(|place| {
            row == place.row && (place.column..place.column + place.width).contains(&column)
        })?;
        let tab = &entries[place.index];
        Some((
            tab.id,
            place.shows_star(tab) && column - place.column < tab.label_column(),
        ))
    }
}

/// What a collapsed group member shows in its first cell.
const COLLAPSED: &str = "|";

/// Wrap in catalog order and show the selected row when the display can only show part of the strip. With
/// `collapse`, every tab after the first of its group takes a `|` cell and a space; the first keeps its name and star.
pub fn layout(tabs: &[Tab], active: u32, columns: usize, max_rows: usize, collapse: bool) -> Strip {
    let columns = columns.max(1);
    let max_rows = max_rows.max(1);
    let (mut row, mut column) = (0, 0);
    let mut placements = Vec::with_capacity(tabs.len());
    for (index, tab) in tabs.iter().enumerate() {
        let collapsed = collapse && index > 0 && tab.continues(&tabs[index - 1]);
        let mut width = if collapsed { 1 } else { tab.label_column() };
        let mut label_bytes = 0;
        for character in tab.caption().chars().take_while(|_| !collapsed) {
            let next = width + cell_width(character);
            if next >= columns {
                break;
            }
            width = next;
            label_bytes += character.len_utf8();
        }
        let width = (width + 1).min(columns);
        if column != 0 && column + width > columns {
            row += 1;
            column = 0;
        }
        placements.push(Placement {
            index,
            row,
            column,
            width,
            label_bytes,
            collapsed,
        });
        column += width;
    }
    let rows = (row + 1).min(max_rows);
    let selected_row = placements
        .iter()
        .find(|place| tabs[place.index].id == active)
        .map_or(0, |place| place.row);
    let first_row = selected_row.saturating_add(1).saturating_sub(rows);
    placements.retain_mut(|place| {
        if (first_row..first_row + rows).contains(&place.row) {
            place.row -= first_row;
            true
        } else {
            false
        }
    });
    Strip {
        tabs: placements,
        rows,
    }
}

#[cfg(test)]
mod pin_order_tests {
    #[test]
    fn pinned_tabs_precede_others_without_changing_their_relative_order() {
        let mut tabs = [(1, false), (2, true), (3, false), (4, true)];
        super::pins_first(&mut tabs, |tab| tab.1);
        assert_eq!(tabs, [(2, true), (4, true), (1, false), (3, false)]);
    }
}

#[cfg(test)]
mod collapse_tests {
    use super::{layout, Tab};
    fn tab(id: u32, label: &str, remote: bool) -> Tab {
        Tab {
            id,
            label: label.into(),
            remote,
            starrable: true,
            ..Tab::default()
        }
    }
    #[test]
    fn collapsed_group_members_take_a_pipe_and_a_space_after_the_first() {
        let tabs = [
            tab(1, "src", false),
            tab(2, "src", false),
            tab(3, "src", true),
            tab(4, "doc", false),
        ];
        let strip = layout(&tabs, 1, 80, 1, true);
        let widths: Vec<_> = strip.tabs.iter().map(|place| place.width).collect();
        assert_eq!(widths, [7, 2, 7, 7], "only the same-host repeat collapses");
        let texts = |i: usize| strip.tabs[i].text(&tabs[i]).collect::<Vec<_>>();
        assert_eq!(texts(0), [(1, "☆"), (3, "src")]);
        assert_eq!(texts(1), [(0, "|")]);
        assert_eq!(strip.hit(strip.tabs[1].column, 0, &tabs), Some((2, false)));
        let open = layout(&tabs, 1, 80, 1, false);
        assert!(open.tabs.iter().all(|place| place.width > 1));
    }
}

#[cfg(test)]
mod group_color_tests {
    #[test]
    fn a_group_name_always_maps_to_the_same_saturated_color() {
        let color = super::group_color("~/src").unwrap();
        assert_eq!(Some(color), super::group_color("~/src"));
        assert!(color.contains(&1.0) && color.contains(&0.0));
        assert_eq!(super::group_color(""), None);
        assert_ne!(super::group_color("a"), super::group_color("b"));
    }
}
