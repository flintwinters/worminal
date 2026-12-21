//! Worp state changes and viewport deltas, independent of framing and communication medium.
use super::Reply;
use crate::{LinkRun, WIRE_CELL_BYTES, WORKSPACE_MAX_COLS, WORKSPACE_MAX_ROWS};
use std::{fmt, io};

pub const MAX_CATALOG_TABS: usize = 4096;
pub const MAX_CATALOG_COLORS: usize = 270;
/// Listings stop at this many entries and set `FILES_TRUNCATED`; the sidebar never shows more.
pub const MAX_FILE_ENTRIES: usize = 1024;
/// Expanded folders nest at most this deep below the listed directory.
pub const MAX_FILE_DEPTH: u32 = 32;
/// A listed directory's `manage.py` contributes at most this many commands of at most `MAX_COMMAND_NAME` bytes.
pub const MAX_FILE_COMMANDS: usize = 256;
pub const MAX_COMMAND_NAME: usize = 64;

/// Whether `name` may name a `FileList` command. A view types it into a shell after `./manage.py `, so only
/// characters no shell treats specially qualify, and a leading `-` cannot read as an option.
pub fn valid_command_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= MAX_COMMAND_NAME
        && name[0] != b'-'
        && name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub tab: u32,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    Catalog(Catalog),
    /// Replace one catalog record title after an initial catalog.
    Title(Vec<u8>),
    FrameStart(FrameState),
    Row {
        row: u32,
        column: Option<u32>,
        cells: CellBuffer,
    },
    CopyRows {
        source: u32,
        destination: u32,
        count: u32,
    },
    Links {
        row: u32,
        runs: Vec<LinkRun>,
    },
    FrameFinish,
    Clipboard(Vec<u8>),
    Bell,
    /// Another view alerted this tab at a severity, or input answered it (0).
    Attention(u32),
    Notification(Vec<u8>),
    Print(Vec<u8>),
    Released,
    Error(Vec<u8>),
    Created,
    Capabilities(u32),
    ServiceInfo(u32),
    CommandDone,
    Selection {
        generation: u32,
        done: bool,
        text: Vec<u8>,
    },
    Reply(Reply),
    Files(FileList),
}

/// A directory listing for the file sidebar (`WIRE_FILES`): a tree in display order, where each expanded
/// folder's own entries follow it one level deeper.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileList {
    pub directory: Vec<u8>,
    /// `FILES_TRUNCATED` and `FILES_UNREADABLE`.
    pub flags: u32,
    pub entries: Vec<FileEntry>,
    /// The commands of the listed directory's `manage.py`, in declaration order (`WIRE_FEATURE_FILE_COMMANDS`).
    pub commands: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub directory: bool,
    /// A folder whose entries follow it (`CommandKind::ExpandDirectory`).
    pub expanded: bool,
    /// Levels below the listed directory.
    pub depth: u32,
    /// How the owning daemon's `worminal.file_colors` styles the name.
    pub style: FileStyle,
    /// One path component: nonempty, without `/` or NUL.
    pub name: Vec<u8>,
}

/// A name's presentation in the cell vocabulary: text `ATTR_*` and `COLOR_*` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStyle {
    pub attributes: u32,
    pub foreground: u32,
    pub background: u32,
}

impl Default for FileStyle {
    fn default() -> Self {
        Self {
            attributes: 0,
            foreground: crate::cell::COLOR_DEFAULT_FOREGROUND,
            background: crate::cell::COLOR_DEFAULT_BACKGROUND,
        }
    }
}

/// Attributes a file name may carry; layout attributes such as `ATTR_WIDE` belong to cells only.
pub const FILE_STYLE_ATTRIBUTES: u32 = crate::cell::ATTR_BOLD
    | crate::cell::ATTR_FAINT
    | crate::cell::ATTR_ITALIC
    | crate::cell::ATTR_UNDERLINE
    | crate::cell::ATTR_BLINK
    | crate::cell::ATTR_REVERSE
    | crate::cell::ATTR_INVISIBLE
    | crate::cell::ATTR_STRUCK;

impl FileStyle {
    pub fn valid(&self) -> bool {
        let color = |value: u32| {
            value < crate::cell::COLOR_COUNT || value & !0xff_ffff == crate::cell::COLOR_TRUECOLOR
        };
        self.attributes & !FILE_STYLE_ATTRIBUTES == 0
            && color(self.foreground)
            && color(self.background)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub closed: u32,
    pub fallback: u32,
    pub tabs: Vec<TabRecord>,
}

impl Catalog {
    /// Return changed terminal indices only if no other reconciliation is needed.
    pub fn terminal_titles(mut self, next: &Self) -> Option<Vec<usize>> {
        if next.closed != 0 || next.fallback != 0 || self.tabs.len() != next.tabs.len() {
            return None;
        }
        let mut changed = Vec::new();
        for (index, (old, new)) in self.tabs.iter_mut().zip(&next.tabs).enumerate() {
            if new.kind == TabKind::Terminal && old.title != new.title {
                changed.push(index);
                old.title.clone_from(&new.title);
            }
        }
        // Compare the complete records after normalizing just those titles. New
        // protocol fields automatically require reconciliation if they change.
        (!changed.is_empty() && self == *next).then_some(changed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Terminal,
    Browser,
}

/// A terminal tab's catalog `directory` is the working directory, optionally followed by NUL and the user of
/// the SSH session in the terminal's foreground. Views that predate the suffix read up to the first NUL.
pub fn directory_field(directory: &[u8], ssh_user: Option<&[u8]>) -> Vec<u8> {
    let mut field = directory.to_vec();
    if let Some(user) = ssh_user {
        field.push(0);
        field.extend_from_slice(user);
    }
    field
}

/// Inverse of [`directory_field`].
pub fn split_directory_field(field: &[u8]) -> (&[u8], Option<&[u8]>) {
    let mut parts = field.splitn(2, |byte| *byte == 0);
    let directory = parts.next().unwrap_or_default();
    (directory, parts.next())
}

/// What a terminal tab is called: the SSH user, else the working directory's last component. Daemon and
/// views share this so grouping by name matches what the strip shows.
pub fn tab_label(directory: &[u8], ssh_user: Option<&[u8]>) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    if let Some(user) = ssh_user {
        return user.to_vec();
    }
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(directory));
    path.file_name()
        .unwrap_or(path.as_os_str())
        .as_bytes()
        .to_vec()
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn labels_prefer_the_ssh_user_and_fall_back_to_the_last_component() {
        assert_eq!(tab_label(b"/srv/work/project", None), b"project");
        assert_eq!(tab_label(b"/srv/work/project/", None), b"project");
        assert_eq!(tab_label(b"/", None), b"/");
        assert_eq!(tab_label(b"/srv/work/project", Some(b"root")), b"root");
        let field = directory_field(b"/x", Some(b"root"));
        assert_eq!(
            split_directory_field(&field),
            (&b"/x"[..], Some(&b"root"[..]))
        );
        assert_eq!(split_directory_field(b"/x"), (&b"/x"[..], None));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabRecord {
    pub id: u32,
    pub kind: TabKind,
    pub url: Vec<u8>,
    pub mode: u32,
    pub cursor: u32,
    pub title: Vec<u8>,
    pub directory: Vec<u8>,
    pub colors: Vec<Vec<u8>>,
    /// The master daemon that owns the tab, empty on this machine. Encoded as a catalog trailer that
    /// only views negotiating `WIRE_FEATURE_HOSTS` receive.
    pub host: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameState {
    pub columns: u32,
    pub rows: u32,
    pub cursor_x: u32,
    pub cursor_y: u32,
    pub scroll: u32,
    pub alternate: bool,
}
impl FrameState {
    pub fn validate(&self) -> io::Result<()> {
        if self.columns == 0
            || self.columns > WORKSPACE_MAX_COLS
            || self.rows == 0
            || self.rows > WORKSPACE_MAX_ROWS
            || self.cursor_x >= self.columns
            || self.cursor_y >= self.rows
            || self.scroll > i32::MAX as u32
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Worp viewport geometry.",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub rune: u32,
    pub attributes: u32,
    pub foreground: u32,
    pub background: u32,
}

/// Canonical packed cells own their incoming allocation. A row header can precede the cells without a copy.
#[derive(Clone)]
pub struct CellBuffer {
    bytes: Vec<u8>,
    offset: usize,
}
impl CellBuffer {
    pub fn new(bytes: Vec<u8>) -> io::Result<Self> {
        Self::from_payload(bytes, 0)
    }
    pub(super) fn from_payload(bytes: Vec<u8>, offset: usize) -> io::Result<Self> {
        let length = bytes
            .len()
            .checked_sub(offset)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        if length == 0
            || length % WIRE_CELL_BYTES as usize != 0
            || length / WIRE_CELL_BYTES as usize > WORKSPACE_MAX_COLS as usize
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Worp cell buffer.",
            ));
        }
        Ok(Self { bytes, offset })
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[self.offset..]
    }
    pub fn len(&self) -> usize {
        self.as_bytes().len() / WIRE_CELL_BYTES as usize
    }
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = Cell> + '_ {
        self.as_bytes()
            .chunks_exact(WIRE_CELL_BYTES as usize)
            .map(|bytes| {
                let number =
                    |first| u32::from_be_bytes(bytes[first..first + 4].try_into().unwrap());
                Cell {
                    rune: number(0),
                    attributes: number(4),
                    foreground: number(8),
                    background: number(12),
                }
            })
    }
}
impl PartialEq for CellBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}
impl Eq for CellBuffer {}
impl fmt::Debug for CellBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CellBuffer")
            .field("cells", &self.len())
            .finish()
    }
}

/// Borrowed producer operations avoid constructing an owned Event for every painted row.
pub enum FrameRef<'a> {
    Start(FrameState),
    Row {
        row: u32,
        column: Option<u32>,
        cells: &'a [u8],
    },
    CopyRows {
        source: u32,
        destination: u32,
        count: u32,
    },
    Links {
        row: u32,
        runs: &'a [u8],
    },
    Finish,
}
