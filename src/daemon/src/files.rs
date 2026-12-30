//! The file sidebar (`worminal.file_sidebar`): list the working directory of each shown terminal tab and
//! watch it, so views receive a `WIRE_FILES` event whenever the shell changes directory or an entry is added,
//! removed or renamed. Hidden tabs are neither listed nor watched; nothing polls. A tab's listing is decided
//! by the daemon that owns it: master tabs carry the master's listings (`masters`), whatever this daemon's
//! configuration says. Folders a view expands (`Sidebar`) are listed and watched the same way, and each tab's
//! listing nests their entries below them. A view may browse a tab's sidebar into another folder, which it lists
//! instead of the working directory until the shell changes directory.
//!
//! The event loop never touches a listed directory. Watching or reading one on an unreachable hard mount (NFS
//! during an outage) sleeps uninterruptibly until the server answers, so a survey thread per directory adds
//! the watch and then lists it, and hands the result back through a channel and a wakeup socket.
use crate::{inotify::Inotify, manage_script, service::Service};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream},
    },
    path::Path,
    sync::{mpsc, Arc},
};
use worminal_config::{file_colors::FileColors, FileSort, FileSortBy};
use worminal_protocol::{
    worp::{
        events::{Event, EventKind, FileEntry, FileList, MAX_FILE_DEPTH, MAX_FILE_ENTRIES},
        v2_events,
    },
    FILES_TRUNCATED, FILES_UNREADABLE, WIRE_FEATURE_FILES, WIRE_FEATURE_FILE_COMMANDS, WIRE_FILES,
};

const MASK: u32 = libc::IN_CREATE
    | libc::IN_CLOSE_WRITE
    | libc::IN_DELETE
    | libc::IN_MOVED_FROM
    | libc::IN_MOVED_TO
    | libc::IN_DELETE_SELF
    | libc::IN_MOVE_SELF
    | libc::IN_ONLYDIR;
/// Surveys running at once. Each one stuck on a stalled mount holds a thread until the mount answers; further
/// directories wait for a slot rather than adding threads.
const MAX_SURVEYS: usize = 8;
const SURVEY_STACK: usize = 64 * 1024;
/// Folders one tab may keep expanded; each costs a watch and a survey.
const MAX_EXPANDED: usize = 64;

/// A finished survey: the directory's watch (`None` when the kernel refused one) and its listing.
struct Surveyed {
    directory: Vec<u8>,
    watch: Option<i32>,
    list: FileList,
}

pub(crate) struct Files {
    sort: FileSort,
    inotify: Arc<Inotify>,
    /// Each surveyed displayed directory's watch; `None` when the kernel refused one, retried only after the
    /// directory stops being displayed.
    watches: BTreeMap<Vec<u8>, Option<i32>>,
    /// The listing of each directory whose watch has reported no change since its survey.
    listings: BTreeMap<Vec<u8>, FileList>,
    /// Changes whenever `listings` does, so unchanged tabs skip composing their trees.
    generation: u64,
    /// Directories being surveyed, each `true` once a change made its coming listing obsolete.
    surveys: BTreeMap<Vec<u8>, bool>,
    /// Changed watches not yet claimed by a finished survey (it added them before handing back its result).
    unclaimed: BTreeSet<i32>,
    results: mpsc::Receiver<Surveyed>,
    sender: mpsc::Sender<Surveyed>,
    wakeup: UnixStream,
    waker: Arc<UnixStream>,
    /// Readiness was reported; only then is the descriptor read.
    pub ready: bool,
    /// A survey woke the loop; only then is the wakeup socket read.
    pub woken: bool,
}

impl Files {
    pub fn new(sort: FileSort) -> io::Result<Self> {
        let (wakeup, waker) = UnixStream::pair()?;
        wakeup.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        let (sender, results) = mpsc::channel();
        Ok(Self {
            sort,
            inotify: Arc::new(Inotify::new()?),
            watches: BTreeMap::new(),
            listings: BTreeMap::new(),
            generation: 0,
            surveys: BTreeMap::new(),
            unclaimed: BTreeSet::new(),
            results,
            sender,
            wakeup,
            waker: Arc::new(waker),
            ready: false,
            woken: false,
        })
    }

    pub fn fd(&self) -> RawFd {
        self.inotify.as_raw_fd()
    }

    pub fn wakeup_fd(&self) -> RawFd {
        self.wakeup.as_raw_fd()
    }

    fn drain(&mut self) -> io::Result<()> {
        if !std::mem::take(&mut self.ready) {
            return Ok(());
        }
        let mut changed = BTreeSet::new();
        let mut overflow = false;
        self.inotify.drain(|event| {
            if event.mask & libc::IN_CLOSE_WRITE != 0
                && event.name != manage_script::NAME.as_bytes()
            {
                return;
            }
            overflow |= event.mask & libc::IN_Q_OVERFLOW != 0;
            changed.insert((event.watch, event.mask & libc::IN_IGNORED != 0));
        })?;
        if changed.is_empty() && !overflow {
            return Ok(());
        }
        self.generation += 1;
        if overflow {
            self.listings.clear();
            self.surveys
                .values_mut()
                .for_each(|obsolete| *obsolete = true);
        }
        for (id, ignored) in changed {
            let directories: Vec<_> = self
                .watches
                .iter()
                .filter(|(_, watch)| **watch == Some(id))
                .map(|(directory, _)| directory.clone())
                .collect();
            if directories.is_empty() && !self.surveys.is_empty() {
                self.unclaimed.insert(id);
            }
            for directory in directories {
                self.listings.remove(&directory);
                if ignored {
                    // The kernel dropped the watch with its directory; a directory recreated at the path is
                    // new, so the next survey watches it again.
                    self.watches.remove(&directory);
                }
            }
        }
        Ok(())
    }

    /// Adopt finished surveys. A directory no longer displayed releases its new watch; a listing a change
    /// already made obsolete is discarded, and the directory is surveyed again.
    fn collect(&mut self, displayed: &BTreeSet<Vec<u8>>) {
        if std::mem::take(&mut self.woken) {
            let mut bytes = [0u8; 64];
            while matches!((&self.wakeup).read(&mut bytes), Ok(count) if count > 0) {}
        }
        while let Ok(surveyed) = self.results.try_recv() {
            let obsolete = self.surveys.remove(&surveyed.directory).unwrap_or(true)
                || surveyed
                    .watch
                    .is_some_and(|id| self.unclaimed.contains(&id));
            if !displayed.contains(&surveyed.directory) {
                if let Some(watch) = surveyed.watch {
                    self.release(watch);
                }
                continue;
            }
            self.watches
                .insert(surveyed.directory.clone(), surveyed.watch);
            if !obsolete {
                self.listings.insert(surveyed.directory, surveyed.list);
                self.generation += 1;
            }
        }
        if self.surveys.is_empty() {
            self.unclaimed.clear();
        }
    }

    /// Remove a kernel watch unless another watched path names the same inode (and so shares it).
    fn release(&self, watch: i32) {
        if !self.watches.values().any(|other| *other == Some(watch)) {
            self.inotify.remove(watch);
        }
    }

    /// Keep exactly the displayed directories watched and survey each one without a current listing.
    fn reconcile(&mut self, displayed: &BTreeSet<Vec<u8>>, colors: &FileColors) {
        let removed: Vec<_> = self
            .watches
            .keys()
            .filter(|directory| !displayed.contains(*directory))
            .cloned()
            .collect();
        for directory in removed {
            if let Some(Some(watch)) = self.watches.remove(&directory) {
                self.release(watch);
            }
        }
        let count = self.listings.len();
        self.listings
            .retain(|directory, _| displayed.contains(directory));
        if self.listings.len() != count {
            self.generation += 1;
        }
        for directory in displayed {
            if self.surveys.len() == MAX_SURVEYS {
                break;
            }
            if self.listings.contains_key(directory) || self.surveys.contains_key(directory) {
                continue;
            }
            if let Err(error) = self.survey(directory.clone(), colors.clone()) {
                crate::process::diagnostic(&format!("File sidebar survey unavailable: {error}"));
                break;
            }
        }
    }

    fn survey(&mut self, directory: Vec<u8>, colors: FileColors) -> io::Result<()> {
        let (inotify, sender, waker) = (
            self.inotify.clone(),
            self.sender.clone(),
            self.waker.clone(),
        );
        let key = directory.clone();
        let sort = self.sort;
        let mask = MASK
            | match sort.by {
                FileSortBy::Name | FileSortBy::Extension => 0,
                FileSortBy::Modified => libc::IN_MODIFY | libc::IN_ATTRIB,
                FileSortBy::Size => libc::IN_MODIFY,
            };
        std::thread::Builder::new()
            .name("worminal-files".into())
            .stack_size(SURVEY_STACK)
            .spawn(move || {
                // Watch before listing, so a change during the listing is reported rather than missed.
                let path = Path::new(std::ffi::OsStr::from_bytes(&directory));
                let watch = inotify.add(path, mask).ok();
                let list = list(&directory, &colors, sort);
                if sender
                    .send(Surveyed {
                        directory,
                        watch,
                        list,
                    })
                    .is_ok()
                {
                    let _ = (&*waker).write(&[1]);
                }
            })?;
        self.surveys.insert(key, false);
        Ok(())
    }

    /// Bring the watches and listings up to date with the displayed directories.
    fn update(&mut self, displayed: &BTreeSet<Vec<u8>>, colors: &FileColors) -> io::Result<()> {
        self.drain()?;
        self.collect(displayed);
        self.reconcile(displayed, colors);
        Ok(())
    }
}

struct ListedEntry {
    entry: FileEntry,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

fn folded(name: &[u8]) -> impl Iterator<Item = u8> + '_ {
    name.iter().map(u8::to_ascii_lowercase)
}

impl ListedEntry {
    fn extension(&self) -> &[u8] {
        Path::new(std::ffi::OsStr::from_bytes(&self.entry.name))
            .extension()
            .unwrap_or_default()
            .as_bytes()
    }

    fn compare(&self, other: &Self, sort: FileSort) -> std::cmp::Ordering {
        let (a, b) = (&self.entry, &other.entry);
        if sort.folders_first && a.directory != b.directory {
            return b.directory.cmp(&a.directory);
        }
        let order = match sort.by {
            FileSortBy::Name => std::cmp::Ordering::Equal,
            FileSortBy::Extension => folded(self.extension()).cmp(folded(other.extension())),
            FileSortBy::Modified => self.modified.cmp(&other.modified),
            FileSortBy::Size => self.size.cmp(&other.size),
        }
        .then_with(|| folded(&a.name).cmp(folded(&b.name)))
        .then_with(|| a.name.cmp(&b.name));
        if sort.descending {
            order.reverse()
        } else {
            order
        }
    }
}

fn list(directory: &[u8], colors: &FileColors, sort: FileSort) -> FileList {
    let path = Path::new(std::ffi::OsStr::from_bytes(directory));
    let mut list = FileList {
        directory: directory.to_vec(),
        commands: manage_script::commands(path),
        ..FileList::default()
    };
    let Ok(entries) = fs::read_dir(path) else {
        list.flags = FILES_UNREADABLE;
        return list;
    };
    let mut listed = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            list.flags |= FILES_UNREADABLE;
            break;
        };
        let name = entry.file_name().as_bytes().to_vec();
        if name.starts_with(b".") {
            continue;
        }
        if listed.len() == MAX_FILE_ENTRIES {
            list.flags |= FILES_TRUNCATED;
            break;
        }
        // The entry's own mode, without following a link; following one costs a second stat only for links.
        let metadata = entry.metadata().ok();
        let mode = metadata.as_ref().map_or(0, MetadataExt::mode);
        let target = (mode & libc::S_IFMT == libc::S_IFLNK).then(|| fs::metadata(entry.path()));
        let directory = mode & libc::S_IFMT == libc::S_IFDIR
            || target
                .as_ref()
                .is_some_and(|target| target.as_ref().is_ok_and(|info| info.is_dir()));
        let broken = target.is_some_and(|target| target.is_err());
        let style = colors.style(mode, broken, &name);
        listed.push(ListedEntry {
            size: metadata.as_ref().map_or(0, fs::Metadata::len),
            modified: metadata.and_then(|info| info.modified().ok()),
            entry: FileEntry {
                directory,
                expanded: false,
                depth: 0,
                style,
                name,
            },
        });
    }
    listed.sort_unstable_by(|a, b| a.compare(b, sort));
    list.entries = listed.into_iter().map(|item| item.entry).collect();
    list
}

/// The path of entry `name` in `directory`.
fn child(directory: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = directory.to_vec();
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

/// `path`'s parent, by its last separator.
fn parent(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(0) => b"/",
        Some(end) => &path[..end],
        None => b"",
    }
}

/// A tab's listed folders. The `root` is the shell's directory, or one a view browsed into until the shell
/// changes directory. Each expanded folder's parent is the root or itself expanded, so every expanded folder is
/// reachable from the root and collapsing a folder collapses everything below it.
#[derive(Default)]
pub(crate) struct Sidebar {
    expanded: BTreeSet<Vec<u8>>,
    root: Vec<u8>,
    /// The shell's directory when the sidebar last followed it.
    shell: Vec<u8>,
    /// The `Files::generation` the tab's listing was composed at; `None` once it needs composing again.
    composed: Option<u64>,
}

impl Sidebar {
    /// Expand or collapse the folder at `path`. A view may ask for a folder of a directory the shell has
    /// already left; only folders reachable from the current one expand.
    pub fn expand(&mut self, path: Vec<u8>, expanded: bool) {
        if expanded {
            let parent = parent(&path);
            if (parent == self.root || self.expanded.contains(parent))
                && self.nests(&path)
                && self.expanded.len() < MAX_EXPANDED
                && self.expanded.insert(path)
            {
                self.composed = None;
            }
        } else if self.expanded.remove(&path) {
            self.retain();
            self.composed = None;
        }
    }

    /// Follow the shell into `directory` when it changes directory, leaving any folder a view browsed into.
    fn follow(&mut self, directory: &[u8]) {
        if self.shell != directory {
            self.shell = directory.to_vec();
            self.enter(directory);
        }
    }

    /// List `path` at the top until the shell changes directory.
    pub fn browse(&mut self, path: Vec<u8>) {
        self.enter(&path);
    }

    /// List `directory` at the top, keeping the expanded folders still reachable from it.
    fn enter(&mut self, directory: &[u8]) {
        if self.root != directory {
            self.root = directory.to_vec();
            self.retain();
            self.composed = None;
        }
    }

    /// Drop folders whose parent is neither the root nor expanded. A parent sorts before its children.
    fn retain(&mut self) {
        let mut kept = BTreeSet::new();
        for path in std::mem::take(&mut self.expanded) {
            let parent = parent(&path);
            if (parent == self.root || kept.contains(parent)) && self.nests(&path) {
                kept.insert(path);
            }
        }
        self.expanded = kept;
    }

    /// Whether the entries of `path`, a folder below the root, stay within `MAX_FILE_DEPTH`: they sit one level
    /// per path component below the root.
    fn nests(&self, path: &[u8]) -> bool {
        let below = &path[self.root.len().min(path.len())..];
        let below = below.strip_prefix(b"/").unwrap_or(below);
        below.split(|byte| *byte == b'/').count() <= MAX_FILE_DEPTH as usize
    }

    /// The directories the tab displays: its own and every expanded folder.
    fn directories(&self) -> impl Iterator<Item = &Vec<u8>> {
        std::iter::once(&self.root).chain(&self.expanded)
    }

    /// The root listing with each expanded folder's entries nested below it, or `None` while a listing the
    /// tree needs is still being surveyed (the tab keeps showing its previous tree meanwhile).
    fn compose(&self, listings: &BTreeMap<Vec<u8>, FileList>) -> Option<FileList> {
        let root = listings.get(&self.root)?;
        let mut tree = FileList {
            directory: root.directory.clone(),
            flags: root.flags,
            entries: Vec::new(),
            commands: root.commands.clone(),
        };
        self.nest(root, 0, listings, &mut tree)?;
        Some(tree)
    }

    fn nest(
        &self,
        list: &FileList,
        depth: u32,
        listings: &BTreeMap<Vec<u8>, FileList>,
        tree: &mut FileList,
    ) -> Option<()> {
        for entry in &list.entries {
            if tree.entries.len() == MAX_FILE_ENTRIES {
                tree.flags |= FILES_TRUNCATED;
                return Some(());
            }
            let path = child(&list.directory, &entry.name);
            let expanded = entry.directory && self.expanded.contains(&path);
            tree.entries.push(FileEntry {
                expanded,
                depth,
                ..entry.clone()
            });
            if expanded {
                self.nest(listings.get(&path)?, depth + 1, listings, tree)?;
            }
        }
        Some(())
    }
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
        let displayed = |tab: &crate::state::Tab| {
            tab.shown && tab.terminal.is_some() && tab.remote.is_none() && !tab.directory.is_empty()
        };
        let mut directories = BTreeSet::new();
        for tab in self.tabs.iter_mut().filter(|tab| displayed(tab)) {
            tab.sidebar.follow(&tab.directory);
            directories.extend(tab.sidebar.directories().cloned());
        }
        files.update(&directories, &worminal_config::get().file_colors)?;
        for index in 0..self.tabs.len() {
            let tab = &mut self.tabs[index];
            if !displayed(tab) {
                if tab.remote.is_none() {
                    // Displaying the tab again sends a fresh listing.
                    tab.files = None;
                    tab.sidebar.composed = None;
                }
                continue;
            }
            if tab.sidebar.composed == Some(files.generation) {
                continue;
            }
            // A changed directory keeps showing its previous listing until its new survey finishes.
            let Some(tree) = tab.sidebar.compose(&files.listings) else {
                continue;
            };
            tab.sidebar.composed = Some(files.generation);
            let event = Event {
                tab: 0,
                kind: EventKind::Files(tree),
            };
            let Ok(frame) = v2_events::encode(&event) else {
                continue;
            };
            let body = frame.body;
            if tab.files.as_ref() != Some(&body) {
                tab.files = Some(body);
                self.send_files(index, None);
            }
        }
        Ok(())
    }

    /// Deliver a tab's listing to one view, or to every view that has subscribed. Views without
    /// `WIRE_FEATURE_FILE_COMMANDS` receive it without its commands.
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
            .map(|(key, view)| (*key, view.features & WIRE_FEATURE_FILE_COMMANDS != 0))
            .collect();
        let mut plain = None;
        for (client, commands) in clients {
            if commands {
                self.queue(client, WIRE_FILES, id, &body);
            } else if let Some(plain) = plain.get_or_insert_with(|| without_commands(&body)) {
                self.queue(client, WIRE_FILES, id, plain);
            }
        }
    }
}

/// A listing body re-encoded without its commands, or `None` if it cannot be (it was validated when cached).
fn without_commands(body: &[u8]) -> Option<Vec<u8>> {
    let packet = worminal_protocol::Packet {
        kind: WIRE_FILES,
        tab: 0,
        body: body.to_vec(),
    };
    let Ok(Some(Event {
        kind: EventKind::Files(mut list),
        ..
    })) = v2_events::decode(packet)
    else {
        return None;
    };
    if list.commands.is_empty() {
        return Some(body.to_vec());
    }
    list.commands.clear();
    let event = Event {
        tab: 0,
        kind: EventKind::Files(list),
    };
    v2_events::encode(&event).ok().map(|frame| frame.body)
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
