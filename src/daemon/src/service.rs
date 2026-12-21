//! Readiness owns stable client/tab identities; recycled descriptor numbers never identify work.
use crate::{
    frames::Outcome,
    process::{self, ChildReaper},
    queue::Queue,
    reactor::{self, PollSet, Signals},
    state::{core, Client, ClientId, Notice, Tab, CLIENT_QUEUE},
};
use std::{
    collections::BTreeMap,
    io,
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStringExt, net::UnixListener},
    },
    path::PathBuf,
    time::{Duration, Instant},
};
use worminal_protocol::worp::events::{Catalog, Event, EventKind};
use worminal_protocol::*;
use worminal_workspace::{
    devices::Registry,
    launch::Launch,
    recovery::{self, Recipe, Recovery},
    socket,
};

const TITLE_INTERVAL: i64 = 100_000_000;
const PTY_EXIT_RECOVERY_GRACE: Duration = Duration::from_secs(1);

pub(crate) struct Service {
    pub workspace_id: String,
    pub api_waits: BTreeMap<ClientId, crate::api_wait::Pending>,
    pub api_wait_check: i64,
    pub listener: UnixListener,
    pub clients: BTreeMap<ClientId, Client>,
    pub tabs: Vec<Tab>,
    pub next_id: u32,
    pub next_client: ClientId,
    pub reaper: ChildReaper,
    pub running: bool,
    pub restored_launch: bool,
    pub pending_replace: BTreeMap<ClientId, (u32, Vec<u8>)>,
    pub handin: Option<(u64, crate::handoff_io::Listener)>,
    pub next_handin: u64,
    recovery: Recovery,
    recovery_deferred_until: Option<i64>,
    pub devices: Registry,
    published: Option<Catalog>,
    pub closed: u32,
    pub fallback: u32,
    epoch: Instant,
    next_directory: i64,
    next_title: i64,
    pub upgrade_watch: Option<crate::upgrade_io::Watch>,
    /// Present while this daemon's `worminal.file_sidebar` is on.
    pub files: Option<crate::files::Files>,
    pub masters: Vec<crate::masters::Master>,
    pub next_master: u64,
    pub masters_path: Option<PathBuf>,
}

#[derive(Clone, Copy)]
enum Source {
    Listener,
    Signals,
    Client(ClientId),
    Terminal(u32),
    Handin(u64),
    Upgrade,
    Files,
    FileSurveys,
    Master(u64),
}

impl Service {
    pub fn now(&self) -> i64 {
        (self.epoch.elapsed().as_nanos().min((i64::MAX - 1) as u128) as i64) + 1
    }
    pub fn index(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }
    pub fn new_id(&mut self) -> io::Result<u32> {
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("workspace tab IDs exhausted"))?;
        Ok(id)
    }

    pub fn emit(&mut self, client: ClientId, mut event: worp::events::Event) {
        // Views that predate master hosts read only the records they know.
        if let worp::events::EventKind::Catalog(catalog) = &mut event.kind {
            if !self
                .clients
                .get(&client)
                .is_some_and(|c| c.features & WIRE_FEATURE_HOSTS != 0)
            {
                for tab in &mut catalog.tabs {
                    tab.host.clear();
                }
            }
        }
        if matches!(event.kind, worp::events::EventKind::Notification(_))
            && !self
                .clients
                .get(&client)
                .is_some_and(|c| c.features & worminal_protocol::WIRE_FEATURE_NOTIFICATIONS != 0)
        {
            return;
        }
        match worp::v2_events::encode(&event) {
            Ok(packet) => self.queue(client, packet.kind, packet.tab, packet.body),
            Err(_) => self.drop_client(client),
        }
    }

    pub fn queue(&mut self, client: ClientId, kind: u32, tab: u32, body: impl AsRef<[u8]>) {
        if self
            .clients
            .get_mut(&client)
            .is_some_and(|c| c.queue(kind, tab, body.as_ref()).is_err())
        {
            self.drop_client(client);
        }
    }

    pub fn notices(&mut self, tab: u32, notices: Vec<Notice>) {
        for notice in notices {
            match notice {
                Notice::Event(client, kind) => self.emit(client, Event { tab, kind }),
                Notice::Diagnostic(bytes) => process::diagnostic(&String::from_utf8_lossy(&bytes)),
            }
        }
    }

    pub fn release(&mut self, index: usize) {
        self.tabs[index].release();
    }

    pub fn take_control(&mut self, index: usize, client: ClientId) {
        if self.tabs[index].controller != Some(client) {
            let previous = self.tabs[index].controller;
            self.release(index);
            if self.clients.contains_key(&client) {
                self.tabs[index].controller = Some(client);
            }
            if let Some(previous) = previous {
                self.emit(
                    previous,
                    Event {
                        tab: self.tabs[index].id,
                        kind: EventKind::Released,
                    },
                );
            }
        }
    }

    /// `Focus` makes a window display one tab (`Pane` adds to the shown ones): mark it shown and every other tab it controls hidden.
    pub fn show(&mut self, index: usize, client: ClientId) {
        for (position, tab) in self.tabs.iter_mut().enumerate() {
            if tab.controller == Some(client) {
                tab.shown = position == index;
            }
        }
    }

    pub fn drop_client(&mut self, client: ClientId) {
        self.clients.remove(&client);
        self.pending_replace.remove(&client);
        self.api_waits.remove(&client);
        for tab in &mut self.tabs {
            if tab.controller == Some(client) {
                tab.release();
            }
            if tab.print_client == Some(client) {
                tab.print_client = None;
            }
        }
    }

    /// Where a tab `client` opens goes: right after the tab its window shows, past that tab's title group, so
    /// terminal and browser tabs opened from a view land beside it. Headless opens (`None`) append. A new
    /// terminal inherits the shown tab's directory, so it joins that group rather than waiting at the end for a
    /// title change that never comes (the label is already settled at creation).
    pub(crate) fn beside_shown(&self, client: Option<ClientId>) -> usize {
        let active = client.and_then(|client| {
            self.tabs
                .iter()
                .position(|tab| tab.shown && tab.controller == Some(client))
        });
        active.map_or(self.tabs.len(), |index| {
            let mut position = index + 1;
            if worminal_config::get().group_tabs_by_title {
                if let Some(group) = self.tabs[index].group() {
                    while self
                        .tabs
                        .get(position)
                        .is_some_and(|next| next.group().as_ref() == Some(&group))
                    {
                        position += 1;
                    }
                }
            }
            position
        })
    }

    pub fn open_terminal(
        &mut self,
        launch: &worminal_workspace::launch::Launch,
        client: Option<ClientId>,
    ) -> io::Result<usize> {
        let id = self.new_id()?;
        let tab = Tab::shell(id, launch, false, client, self.reaper.clone())?;
        if client.is_none() && !tab.terminal.as_ref().unwrap().pty.launch_succeeded() {
            return Err(io::Error::other(
                "Program or working directory could not be opened.",
            ));
        }
        let position = self.beside_shown(client);
        self.tabs.insert(position, tab);
        self.restored_launch = false;
        Ok(position)
    }

    pub fn open_browser(&mut self, url: Vec<u8>, client: Option<ClientId>) -> io::Result<u32> {
        let id = self.new_id()?;
        let position = self.beside_shown(client);
        self.tabs.insert(position, Tab::browser(id, url));
        self.restored_launch = false;
        Ok(id)
    }

    fn restored_tabs(&mut self, recipes: Vec<Recipe>) -> io::Result<Vec<Tab>> {
        recipes
            .into_iter()
            .map(|recipe| {
                let id = self.new_id()?;
                if recipe.url.is_empty() {
                    Tab::shell(
                        id,
                        &Launch::restore(recipe.directory),
                        true,
                        None,
                        self.reaper.clone(),
                    )
                } else {
                    Ok(Tab::browser(id, recipe.url))
                }
            })
            .collect()
    }

    pub fn recover_tabs(&mut self, checkpoint: u64, now: i64) -> io::Result<()> {
        let recipes = self.recovery.history().load(checkpoint)?;
        let local_count = self.tabs.iter().filter(|tab| tab.remote.is_none()).count();
        if local_count + recipes.len() > recovery::RESTORE_TABS as usize {
            return Err(io::Error::other(
                "Recovered tabs would exceed the workspace recovery limit.",
            ));
        }
        let tabs = self.restored_tabs(recipes)?;
        if tabs.iter().any(|tab| {
            tab.terminal
                .as_ref()
                .is_some_and(|term| !term.pty.launch_succeeded())
        }) {
            return Err(io::Error::other("A recovered shell could not start."));
        }
        self.tabs.extend(tabs);
        self.restored_launch = false;
        self.publish(now)
    }

    pub fn close(&mut self, index: usize) {
        self.closed = self.tabs[index].id;
        self.pending_replace.retain(|_, (id, _)| *id != self.closed);
        // Selection moves left, as in other tabbed UIs; only the first tab falls back to its right neighbour.
        self.fallback = index
            .checked_sub(1)
            .map(|i| &self.tabs[i])
            .or_else(|| self.tabs.get(index + 1))
            .map_or(0, |tab| tab.id);
        self.release(index);
        self.tabs.remove(index);
    }

    /// The tab takes `position` (clamped), shifting those between. Shown/controller state is per tab, not per slot.
    /// A position between two members of a title group the tab is not in is refused: drags never cross hosts,
    /// and never split a group unless `worminal.break_up_tab_groups` allows it.
    pub fn reorder(&mut self, index: usize, position: usize) {
        let tab = self.tabs.remove(index);
        let position = position.min(self.tabs.len());
        let group = |i: usize| self.tabs.get(i).and_then(Tab::group);
        let host = tab.remote.as_ref().map(|remote| remote.host.as_slice());
        let own = tab.group();
        let breaking = worminal_config::get().break_up_tab_groups;
        let refused = position
            .checked_sub(1)
            .and_then(group)
            .is_some_and(|before| {
                group(position).as_ref() == Some(&before)
                    && (before.0 != host || (!breaking && own.as_ref() != Some(&before)))
            });
        self.tabs
            .insert(if refused { index } else { position }, tab);
    }

    /// Where a tab whose label changed belongs: beside the nearest tab of its group, unless
    /// a neighbour already is one. The position is for `reorder`.
    fn group_position(&self, index: usize) -> Option<usize> {
        let group = self.tabs[index].group();
        let same = |i: &usize| *i != index && self.tabs[*i].group() == group;
        if group.is_some()
            && [index.wrapping_sub(1), index + 1]
                .iter()
                .any(|i| *i < self.tabs.len() && same(i))
        {
            return None;
        }
        let nearest = group
            .is_some()
            .then(|| {
                (0..self.tabs.len())
                    .filter(same)
                    .min_by_key(|i| i.abs_diff(index))
            })
            .flatten();
        let Some(nearest) = nearest else {
            // A renamed member can split its former group even when its new label has no match.
            let before = index.checked_sub(1).and_then(|i| self.tabs.get(i))?;
            let after = self.tabs.get(index + 1)?;
            let previous = before.group();
            if previous.is_none() || previous != after.group() {
                return None;
            }
            let mut end = index + 1;
            while self
                .tabs
                .get(end + 1)
                .is_some_and(|tab| tab.group() == previous)
            {
                end += 1;
            }
            return Some(end);
        };
        // After removal, tabs past `index` shift down one.
        Some(if nearest < index {
            nearest + 1
        } else {
            nearest
        })
    }

    /// Labels follow the working directory (or SSH user); tabs showing the same one stay together.
    pub fn group_by_title(&mut self) {
        let grouping = worminal_config::get().group_tabs_by_title;
        let pending: Vec<u32> = self
            .tabs
            .iter_mut()
            .filter_map(|tab| std::mem::take(&mut tab.regroup).then_some(tab.id))
            .collect();
        for id in pending {
            if !grouping {
                continue;
            }
            let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
                continue;
            };
            if let Some(position) = self.group_position(index) {
                self.reorder(index, position);
            }
        }
    }

    pub fn send_frame(&mut self, index: usize, full: bool, now: i64) -> io::Result<bool> {
        let tab = &mut self.tabs[index];
        let Some(terminal) = &mut tab.terminal else {
            return Ok(false);
        };
        let Some(client_id) = tab.controller else {
            if core(terminal.engine.frame(now))?.redraw_deadline == 0 {
                core(terminal.engine.clean())?;
                tab.pending_frame = false;
            }
            return Ok(false);
        };
        let Some(client) = self.clients.get_mut(&client_id) else {
            tab.release();
            return Ok(false);
        };
        if !client.ready {
            return Ok(false);
        }
        // A hidden tab keeps its baseline and engine damage; focusing it sends one delta. Hidden
        // tabs that streamed every update cost remote links bandwidth no window displayed.
        let hidden = client.features & WIRE_FEATURE_FOCUSED_FRAMES != 0 && !tab.shown;
        if hidden {
            if full {
                tab.screen.bytes.clear();
            }
            tab.pending_frame = false;
            return Ok(false);
        }
        if client.needs_resync || client.output.len() >= WORKSPACE_FRAME_BACKLOG_BYTES as usize {
            // The baseline still describes ordered queued bytes. Retain damage for one later delta,
            // but remember explicit full-frame requests across the congestion gate.
            if full {
                tab.screen.bytes.clear();
            }
            client.needs_resync = true;
            tab.pending_frame = false;
            return Ok(false);
        }
        let result = tab.screen.replicate_encoded(
            &mut terminal.engine,
            &mut client.output,
            tab.id,
            full,
            client.features,
            tab.frame_reply,
            now,
        );
        match result {
            Ok(Outcome::Held) => {
                tab.pending_frame = true;
                Ok(false)
            }
            Ok(outcome) => {
                tab.pending_frame = false;
                if outcome == Outcome::Sent {
                    tab.frame_reply = false;
                }
                Ok(outcome == Outcome::Sent)
            }
            Err(error) => {
                process::diagnostic(&format!("Client frame queue: {error}"));
                self.drop_client(client_id);
                Ok(false)
            }
        }
    }

    fn catalog(&mut self, now: i64) -> io::Result<Catalog> {
        Ok(Catalog {
            closed: self.closed,
            fallback: self.fallback,
            tabs: self
                .tabs
                .iter_mut()
                .map(|tab| tab.metadata_record(now).cloned())
                .collect::<io::Result<_>>()?,
        })
    }

    pub fn send_catalog(&mut self, client: ClientId, now: i64) -> io::Result<()> {
        for index in 0..self.tabs.len() {
            if self.tabs[index].pending_frame {
                self.send_frame(index, false, now)?;
            }
        }
        let bytes = self.catalog(now)?;
        // A subscriber may see an intermediate title that reverts before the
        // deadline. Reestablish a shared baseline before sending more deltas.
        if self.published.as_ref() != Some(&bytes) {
            self.published = None;
        }
        self.emit(
            client,
            Event {
                tab: 0,
                kind: EventKind::Catalog(bytes),
            },
        );
        Ok(())
    }

    fn save(&mut self) {
        if self.recovery_deferred_until.is_some() {
            return;
        }
        let home = std::env::var_os("HOME")
            .unwrap_or_else(|| "/".into())
            .into_vec();
        let recipes: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| tab.remote.is_none())
            .map(|tab| {
                Recipe::for_tab(
                    &tab.directory,
                    tab.url.as_deref().unwrap_or_default(),
                    &home,
                )
            })
            .collect();
        if let Err(error) = self.recovery.save(&recipes) {
            process::diagnostic(&format!("Workspace recovery save: {error}"));
        }
    }

    /// Tell every view that negotiated attention, except `skip` (the one that raised it), about a change.
    pub fn set_attention(&mut self, index: usize, severity: u32, skip: Option<ClientId>) {
        if std::mem::replace(&mut self.tabs[index].attention, severity) == severity {
            return;
        }
        let tab = self.tabs[index].id;
        let clients: Vec<_> = self
            .clients
            .values()
            .filter(|c| {
                c.ready
                    && Some(c.id) != skip
                    && c.features & worminal_protocol::WIRE_FEATURE_ATTENTION != 0
            })
            .map(|c| c.id)
            .collect();
        for client in clients {
            self.emit(
                client,
                Event {
                    tab,
                    kind: EventKind::Attention(severity),
                },
            );
        }
    }

    pub fn publish(&mut self, now: i64) -> io::Result<()> {
        let mut bytes = self.catalog(now)?;
        if self.published.as_ref() == Some(&bytes) {
            return Ok(());
        }
        // Corresponding frames precede changed modes/titles. A gated tab retains its prior catalog entry.
        for index in 0..self.tabs.len() {
            if self.tabs[index].pending_frame {
                self.send_frame(index, false, now)?;
            }
        }
        // A title-only update retains the catalog's ordering and all other metadata.
        // Clients opt in after receiving a full baseline and reconstruct the same catalog.
        let title = self
            .published
            .take()
            .and_then(|old| old.terminal_titles(&bytes))
            .and_then(|indices| match indices.as_slice() {
                [index] => Some(&bytes.tabs[*index]),
                _ => None,
            });
        let clients: Vec<_> = self
            .clients
            .values()
            .filter(|client| client.ready)
            .map(|client| (client.id, client.features & WIRE_FEATURE_TITLE != 0))
            .collect();
        for (client, supports_title) in clients {
            let event = if let Some(tab) = title.filter(|_| supports_title) {
                Event {
                    tab: tab.id,
                    kind: EventKind::Title(tab.title.clone()),
                }
            } else {
                Event {
                    tab: 0,
                    kind: EventKind::Catalog(bytes.clone()),
                }
            };
            self.emit(client, event);
        }
        bytes.closed = 0;
        bytes.fallback = 0;
        self.published = Some(bytes);
        self.closed = 0;
        self.fallback = 0;
        self.save();
        Ok(())
    }

    pub fn accept(&mut self) -> io::Result<()> {
        // Bound accepts so a stream of new connections cannot starve established tabs.
        for _ in 0..32 {
            let socket = match self.listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            let Ok(pid) = process::peer_pid(socket.as_raw_fd()) else {
                continue;
            };
            socket.set_nonblocking(true)?;
            let id = self.next_client;
            self.next_client = id
                .checked_add(1)
                .ok_or_else(|| io::Error::other("client IDs exhausted"))?;
            self.clients.insert(
                id,
                Client {
                    id,
                    socket,
                    pid,
                    ready: false,
                    features: 0,
                    decoder: Decoder::default(),
                    output: Queue::new(CLIENT_QUEUE),
                    needs_resync: false,
                    selection: None,
                },
            );
        }
        Ok(())
    }

    fn wait<'a>(
        &mut self,
        signals: &Signals,
        poll: &'a mut PollSet,
        sources: &mut Vec<Source>,
    ) -> io::Result<impl Iterator<Item = reactor::Ready> + 'a> {
        self.flush_queued();
        poll.clear();
        sources.clear();
        let mut watch_fd = |fd, write, source| {
            poll.push(fd, true, write);
            sources.push(source);
        };
        watch_fd(self.listener.as_raw_fd(), false, Source::Listener);
        watch_fd(signals.fd(), false, Source::Signals);
        if let Some(watch) = &self.upgrade_watch {
            watch_fd(watch.as_raw_fd(), false, Source::Upgrade);
        }
        if let Some(files) = &self.files {
            watch_fd(files.fd(), false, Source::Files);
            watch_fd(files.wakeup_fd(), false, Source::FileSurveys);
        }
        if let Some((id, listener)) = &self.handin {
            watch_fd(listener.as_raw_fd(), false, Source::Handin(*id));
        }
        for (&id, client) in &self.clients {
            watch_fd(
                client.socket.as_raw_fd(),
                !client.output.is_empty(),
                Source::Client(id),
            );
        }
        for master in &self.masters {
            if let Some((fd, write)) = master.fd() {
                watch_fd(fd, write, Source::Master(master.serial));
            }
        }
        let now = self.now();
        let mut deadline = self.api_waits.values().map(|wait| wait.deadline).min();
        if self
            .tabs
            .iter()
            .any(|tab| tab.title_dirty && !tab.catalog_pending)
        {
            // A producer running at 20 or 30 Hz often writes just after 100 ms.
            // Let that PTY wake deliver the title. Bound the extra wait if it stops.
            let due = self.next_title + i64::from(WORKSPACE_FRAME_INTERVAL_NS) / 2;
            deadline = Some(deadline.map_or(due, |old| old.min(due)));
        }
        if let Some(recovery) = self.recovery_deferred_until {
            deadline = Some(deadline.map_or(recovery, |old| old.min(recovery)));
        }
        if let Some(retry) = self.retry_masters(now) {
            deadline = Some(deadline.map_or(retry, |old| old.min(retry)));
        }
        if !self.api_waits.is_empty() {
            deadline = Some(deadline.unwrap().min(self.api_wait_check));
        }
        for tab in &mut self.tabs {
            if let Some(terminal) = &mut tab.terminal {
                if let Some(fd) = terminal.pty.fd() {
                    watch_fd(fd, !terminal.input.is_empty(), Source::Terminal(tab.id));
                }
                let frame = core(terminal.engine.frame(now))?;
                let due = if frame.redraw_deadline != 0 {
                    Some(frame.redraw_deadline)
                } else {
                    tab.pending_frame.then_some(tab.next_output_frame)
                };
                if let Some(due) = due {
                    deadline = Some(deadline.map_or(due, |old: i64| old.min(due)));
                }
            }
        }
        if self.tabs.iter().any(|tab| tab.terminal.is_some()) {
            deadline =
                Some(deadline.map_or(self.next_directory, |old| old.min(self.next_directory)));
        }
        poll.wait(deadline.map(|due| (due - now).max(0)))
    }

    fn flush_due_frames(&mut self, now: i64) -> io::Result<()> {
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            if tab.pending_frame
                && now >= tab.next_output_frame
                && self.send_frame(index, false, now)?
            {
                self.tabs[index].next_output_frame = now + WORKSPACE_FRAME_INTERVAL_NS as i64;
                self.tabs[index].input_frame = false;
            }
        }
        Ok(())
    }

    fn publish_due(&mut self, now: i64) -> io::Result<()> {
        if self.closed != 0
            || self
                .tabs
                .iter()
                .any(|tab| tab.catalog_dirty || tab.catalog_pending)
            || self.published.is_none()
            || (now >= self.next_title && self.tabs.iter().any(|tab| tab.title_dirty))
        {
            let had_titles = self.tabs.iter().any(|tab| tab.title_dirty);
            self.publish(now)?;
            if had_titles {
                for tab in &mut self.tabs {
                    if !tab.catalog_pending {
                        tab.title_dirty = false;
                    }
                }
                self.next_title = now + TITLE_INTERVAL;
            }
        }
        Ok(())
    }

    fn maintain(&mut self) -> io::Result<()> {
        self.reaper.reap();
        let now = self.now();
        if now >= self.next_directory {
            for tab in &mut self.tabs {
                tab.refresh_directory(now);
            }
            self.next_directory = now + WORKSPACE_DIRECTORY_INTERVAL_NS as i64;
        }
        self.refresh_files()?;
        let mut index = 0;
        while index < self.tabs.len() {
            if self.tabs[index]
                .terminal
                .as_ref()
                .is_some_and(|t| t.pty.fd().is_none())
            {
                // Session teardown can close PTYs before the daemon receives its stop signal.
                // Publish the exit immediately, but keep the previous recipes during that race.
                self.recovery_deferred_until =
                    Some(now + PTY_EXIT_RECOVERY_GRACE.as_nanos() as i64);
                self.close(index);
            } else {
                index += 1;
            }
        }
        self.flush_due_frames(now)?;
        self.finish_api_waits(now)?;
        self.group_by_title();
        self.publish_due(now)?;
        if self.recovery_deferred_until.is_some_and(|due| now >= due) {
            self.recovery_deferred_until = None;
            self.save();
        }
        self.reconcile_masters(now)?;
        self.resync(now)
    }

    fn run(&mut self, signals: Signals) -> io::Result<()> {
        process::diagnostic(&format!(
            "Workspace service started (protocol {WIRE_VERSION})"
        ));
        match crate::upgrade_io::Watch::new() {
            Ok(watch) => self.upgrade_watch = Some(watch),
            Err(error) => {
                process::diagnostic(&format!("Automatic upgrade watch unavailable: {error}"))
            }
        }
        if worminal_config::get().file_sidebar {
            match crate::files::Files::new() {
                Ok(files) => self.files = Some(files),
                Err(error) => process::diagnostic(&format!("File sidebar unavailable: {error}")),
            }
        }
        let mut poll = PollSet::default();
        let mut sources = Vec::new();
        while self.running {
            if signals.stopping() {
                break;
            }
            if self.try_upgrade() {
                // Ownership is already committed. Never broadcast or checkpoint the emptied donor.
                return Ok(());
            }
            self.maintain()?;
            let ready = self.wait(&signals, &mut poll, &mut sources)?;
            for ready in ready {
                // An earlier callback can close/reuse an FD. Stable IDs reject obsolete readiness.
                match sources[ready.index] {
                    Source::Listener => self.accept()?,
                    Source::Signals => {
                        self.running &= !signals.shutdown_requested()?;
                        self.reaper.reap();
                    }
                    Source::Client(id) => self.client_ready(id, ready.read, ready.write)?,
                    Source::Terminal(id) => self.terminal_ready(id, ready.read, ready.write)?,
                    Source::Handin(id) => self.receive_handoff(id, &signals),
                    Source::Upgrade => {} // The next loop drains the watch before any state publication.
                    Source::Files => {
                        if let Some(files) = &mut self.files {
                            files.ready = true;
                        }
                    }
                    Source::FileSurveys => {
                        if let Some(files) = &mut self.files {
                            files.woken = true;
                        }
                    }
                    Source::Master(serial) => {
                        let now = self.now();
                        self.master_ready(serial, ready.read, ready.write, now)?;
                    }
                }
                if !self.running || signals.stopping() {
                    break;
                }
            }
        }
        self.save();
        process::diagnostic("Workspace service stopped");
        Ok(())
    }
}

pub(crate) fn recovery_root() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_else(|| "/".into());
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(home).join(".local/state"))
}

fn create(scope: &[u8], listener: UnixListener) -> io::Result<(Service, io::Result<Vec<Recipe>>)> {
    listener.set_nonblocking(true)?;
    let recovery_path = recovery::path(&recovery_root(), scope)?;
    let masters_path = crate::masters::path(&recovery_path);
    let (recovery, recipes) = Recovery::open(recovery_path);
    let service = Service {
        workspace_id: std::fs::read_to_string("/proc/sys/kernel/random/uuid")?
            .trim()
            .to_owned(),
        api_waits: BTreeMap::new(),
        api_wait_check: 0,
        listener,
        clients: BTreeMap::new(),
        tabs: Vec::new(),
        next_id: 1,
        next_client: 1,
        reaper: ChildReaper::default(),
        running: true,
        restored_launch: false,
        pending_replace: BTreeMap::new(),
        handin: None,
        next_handin: 1,
        recovery,
        recovery_deferred_until: None,
        devices: Registry::new(worminal_config::devices_path()),
        published: None,
        closed: 0,
        fallback: 0,
        epoch: Instant::now(),
        next_directory: 0,
        next_title: 0,
        upgrade_watch: None,
        files: None,
        masters: Vec::new(),
        next_master: 0,
        masters_path: Some(masters_path),
    };
    Ok((service, recipes))
}

pub fn serve(scope: &[u8]) -> io::Result<()> {
    let signals = Signals::new()?;
    let (mut service, recipes) = create(scope, socket::listen(process::uid(), scope)?)?;
    match recipes {
        Ok(recipes) => {
            service.tabs = service.restored_tabs(recipes)?;
            service.restored_launch = !service.tabs.is_empty();
        }
        Err(error) => process::diagnostic(&format!("Workspace recovery read: {error}")),
    }
    service.restore_masters(false);
    service.run(signals)
}

pub(crate) fn receive_upgrade(scope: &[u8], legacy: bool) -> io::Result<()> {
    let (listener, receiving) = crate::upgrade_io::inherited_listeners()?;
    let manifest = legacy
        .then(crate::upgrade_io::Manifest::inherited)
        .transpose()?;
    // Mandatory signal setup must succeed before any C can transfer authority. A post-commit
    // signalfd failure would otherwise drop the imported PTYs after the donor had disowned them.
    let signals = Signals::new()?;
    let (mut service, recipes) = create(scope, listener)?;
    if let Err(error) = recipes {
        process::diagnostic(&format!("Workspace recovery read: {error}"));
    }
    // A replacement imports live ownership, never recipe-based shells, even if recipes already exist.
    crate::upgrade_io::wait_receiver(&receiving)?;
    let incoming = match &manifest {
        None => crate::handoff::Incoming::Upgrade,
        Some(manifest) => crate::handoff::Incoming::Mapped {
            ids: &manifest.ids,
            next_id: manifest.next_id,
            retiring_pid: manifest.retiring_pid,
        },
    };
    crate::handoff::receive(
        receiving.accept()?,
        &mut service.tabs,
        &mut service.next_id,
        &service.reaper,
        incoming,
        &signals,
    )?;
    drop(manifest);
    drop(receiving);
    service.restore_masters(true);
    service.run(signals)
}

#[cfg(test)]
#[path = "network_tests.rs"]
mod network_tests;
#[cfg(test)]
#[path = "title_tests.rs"]
mod title_tests;

#[test]
fn busy_tab_does_not_delay_another_tabs_prompt() {
    let mut fixture = network_tests::Fixture::sized(9, 40, 4, 2);
    let service = &mut fixture.service;
    for index in 0..2 {
        service.send_frame(index, true, 1).unwrap();
    }
    service.tabs[0].feed(b"busy", 2).unwrap();
    service.flush_due_frames(2).unwrap();
    service.tabs[0].feed(b"more", 3).unwrap();
    service.tabs[1].feed(b"prompt", 3).unwrap();
    service.flush_due_frames(3).unwrap();
    assert!(service.tabs[0].pending_frame);
    assert!(!service.tabs[1].pending_frame);
    service
        .flush_due_frames(2 + WORKSPACE_FRAME_INTERVAL_NS as i64)
        .unwrap();
    assert!(!service.tabs[0].pending_frame);
}

#[cfg(test)]
#[path = "grouping_tests.rs"]
mod grouping_tests;
