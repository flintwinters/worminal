//! The file sidebar (`worminal.file_sidebar`): list the working directory of each shown terminal tab and
//! watch it, so views receive a `WIRE_FILES` event whenever the shell changes directory or an entry is added,
//! removed or renamed. Hidden tabs are neither listed nor watched; nothing polls. A tab's listing is decided
//! by the daemon that owns it: master tabs carry the master's listings (`masters`), whatever this daemon's
//! configuration says.
use crate::{inotify::Inotify, service::Service};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};
use worminal_config::file_colors::FileColors;
use worminal_protocol::{
    worp::{
        events::{Event, EventKind, FileEntry, FileList, MAX_FILE_ENTRIES},
        v2_events,
    },
    FILES_TRUNCATED, FILES_UNREADABLE, WIRE_FEATURE_FILES, WIRE_FILES,
};

/// Entries appearing, disappearing or being renamed; content changes never alter a listing. The watched
/// directory's own deletion or move invalidates it too.
const MASK: u32 = libc::IN_CREATE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;

pub(crate) struct Files {
    inotify: Inotify,
    /// Each displayed directory's watch; `None` when the kernel refused one, retried only after the directory
    /// stops being displayed.
    watches: BTreeMap<Vec<u8>, Option<i32>>,
    /// Directories whose watch reported a change since they were last listed.
    stale: BTreeSet<Vec<u8>>,
    /// The directory each displayed tab was last listed for.
    listed: BTreeMap<u32, Vec<u8>>,
    /// Readiness was reported; only then is the descriptor read.
    pub ready: bool,
}

impl Files {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            inotify: Inotify::new()?,
            watches: BTreeMap::new(),
            stale: BTreeSet::new(),
            listed: BTreeMap::new(),
            ready: false,
        })
    }

    pub fn fd(&self) -> std::os::fd::RawFd {
        std::os::fd::AsRawFd::as_raw_fd(&self.inotify)
    }

    fn drain(&mut self) -> io::Result<()> {
        if !std::mem::take(&mut self.ready) {
            return Ok(());
        }
        let mut changed = BTreeSet::new();
        let mut overflow = false;
        self.inotify.drain(|event| {
            overflow |= event.mask & libc::IN_Q_OVERFLOW != 0;
            changed.insert((event.watch, event.mask & libc::IN_IGNORED != 0));
        })?;
        for (directory, watch) in &mut self.watches {
            let Some(id) = *watch else { continue };
            if overflow || changed.contains(&(id, false)) {
                self.stale.insert(directory.clone());
            }
            if changed.contains(&(id, true)) {
                // The kernel dropped the watch with its directory; a directory recreated at the path is new.
                self.stale.insert(directory.clone());
                *watch = None;
            }
        }
        // Dropped watches are added again, once, by the next reconciliation.
        self.watches.retain(|_, watch| watch.is_some());
        Ok(())
    }

    /// Keep exactly the displayed directories watched. Paths naming one inode share a kernel watch, which is
    /// removed only when no displayed path still uses it.
    fn reconcile(&mut self, displayed: &BTreeSet<Vec<u8>>) {
        let removed: Vec<_> = self
            .watches
            .keys()
            .filter(|directory| !displayed.contains(*directory))
            .cloned()
            .collect();
        for directory in removed {
            if let Some(Some(watch)) = self.watches.remove(&directory) {
                if !self.watches.values().any(|other| *other == Some(watch)) {
                    self.inotify.remove(watch);
                }
            }
            self.stale.remove(&directory);
        }
        for directory in displayed {
            if !self.watches.contains_key(directory) {
                let path = Path::new(std::ffi::OsStr::from_bytes(directory));
                self.watches
                    .insert(directory.clone(), self.inotify.add(path, MASK).ok());
            }
        }
    }
}

/// Immediate entries, hidden ones omitted, folders first, each case-insensitively by name. At most
/// `MAX_FILE_ENTRIES` are read; a larger directory is marked truncated rather than read to its end. Each
/// entry carries its `colors` style, resolved here so remote views draw the owning daemon's colors.
pub(crate) fn list(directory: &[u8], colors: &FileColors) -> FileList {
    let path = Path::new(std::ffi::OsStr::from_bytes(directory));
    let mut list = FileList {
        directory: directory.to_vec(),
        ..FileList::default()
    };
    let Ok(entries) = fs::read_dir(path) else {
        list.flags = FILES_UNREADABLE;
        return list;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            list.flags |= FILES_UNREADABLE;
            break;
        };
        let name = entry.file_name().as_bytes().to_vec();
        if name.starts_with(b".") {
            continue;
        }
        if list.entries.len() == MAX_FILE_ENTRIES {
            list.flags |= FILES_TRUNCATED;
            break;
        }
        // The entry's own mode, without following a link; following one costs a second stat only for links.
        let mode = entry.metadata().map_or(0, |info| info.mode());
        let target = (mode & libc::S_IFMT == libc::S_IFLNK).then(|| fs::metadata(entry.path()));
        let directory = mode & libc::S_IFMT == libc::S_IFDIR
            || target
                .as_ref()
                .is_some_and(|target| target.as_ref().is_ok_and(|info| info.is_dir()));
        let broken = target.is_some_and(|target| target.is_err());
        let style = colors.style(mode, broken, &name);
        list.entries.push(FileEntry {
            directory,
            style,
            name,
        });
    }
    list.entries.sort_by(|a, b| {
        (!a.directory, a.name.to_ascii_lowercase(), &a.name).cmp(&(
            !b.directory,
            b.name.to_ascii_lowercase(),
            &b.name,
        ))
    });
    list
}

impl Service {
    /// Bring every displayed local terminal tab's listing up to date and send the changed ones.
    pub fn refresh_files(&mut self) -> io::Result<()> {
        let Some(mut files) = self.files.take() else {
            return Ok(());
        };
        let result = self.refresh_files_with(&mut files);
        self.files = Some(files);
        result
    }

    fn refresh_files_with(&mut self, files: &mut Files) -> io::Result<()> {
        files.drain()?;
        let displayed = |tab: &crate::state::Tab| {
            tab.shown && tab.terminal.is_some() && tab.remote.is_none() && !tab.directory.is_empty()
        };
        let directories = self
            .tabs
            .iter()
            .filter(|tab| displayed(tab))
            .map(|tab| tab.directory.clone())
            .collect();
        files.reconcile(&directories);
        files
            .listed
            .retain(|id, _| self.tabs.iter().any(|tab| tab.id == *id && displayed(tab)));
        // One read per directory, however many tabs display it.
        let mut bodies = BTreeMap::new();
        for index in 0..self.tabs.len() {
            let tab = &mut self.tabs[index];
            if !displayed(tab) {
                if tab.remote.is_none() {
                    // Displaying the tab again sends a fresh listing.
                    tab.files = None;
                }
                continue;
            }
            if files.listed.get(&tab.id) == Some(&tab.directory)
                && !files.stale.contains(&tab.directory)
            {
                continue;
            }
            files.listed.insert(tab.id, tab.directory.clone());
            let id = tab.id;
            let body = match bodies.get(&tab.directory) {
                Some(body) => Vec::clone(body),
                None => {
                    let event = Event {
                        tab: id,
                        kind: EventKind::Files(list(
                            &tab.directory,
                            &worminal_config::get().file_colors,
                        )),
                    };
                    let body = v2_events::encode(&event)?.body;
                    bodies.insert(tab.directory.clone(), body.clone());
                    body
                }
            };
            if tab.files.as_ref() != Some(&body) {
                tab.files = Some(body);
                self.send_files(index, None);
            }
        }
        files.stale.clear();
        Ok(())
    }

    /// Deliver a tab's listing to one view, or to every view that has subscribed.
    pub fn send_files(&mut self, index: usize, client: Option<crate::state::ClientId>) {
        let Some(body) = self.tabs[index].files.clone() else {
            return;
        };
        let id = self.tabs[index].id;
        let clients: Vec<_> = self
            .clients
            .iter()
            .filter(|(key, view)| {
                client.is_none_or(|client| client == **key)
                    && view.ready
                    && view.features & WIRE_FEATURE_FILES != 0
            })
            .map(|(key, _)| *key)
            .collect();
        for client in clients {
            self.queue(client, WIRE_FILES, id, &body);
        }
    }
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
