use crate::{
    process::{ChildReaper, Pty},
    queue::Queue,
};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::unix::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::PathBuf,
};
use worminal_engine::{self as terminal, Engine, Event, Frame, TransportState};
use worminal_protocol::{Buffer, Decoder, WORKSPACE_INITIAL_CURSOR};
use worminal_workspace::launch::Launch;

pub(crate) type ClientId = u64;
pub(crate) const CLIENT_QUEUE: usize = worminal_protocol::WORKSPACE_CLIENT_QUEUE_BYTES as usize;
pub(crate) const INPUT_QUEUE: usize = worminal_protocol::WORKSPACE_INPUT_QUEUE_BYTES as usize;

pub(crate) fn core<T>(value: Result<T, terminal::Error>) -> io::Result<T> {
    value.map_err(|error| io::Error::other(format!("terminal engine status {}", error.0)))
}

pub(crate) struct Client {
    pub id: ClientId,
    pub socket: std::os::unix::net::UnixStream,
    pub pid: libc::pid_t,
    pub ready: bool,
    pub features: u32,
    pub decoder: Decoder,
    pub output: Queue,
    pub needs_resync: bool,
    pub selection: Option<(u32, u32, Vec<u8>, usize)>,
}

impl Client {
    pub fn queue(&mut self, kind: u32, tab: u32, body: &[u8]) -> io::Result<()> {
        // Preflight the complete transport budget before copying potentially large imported metadata.
        let mut encoded = Buffer::with_limit(self.output.remaining());
        encoded.append_packet_bytes(kind, tab, body)?;
        self.output.append(encoded.as_bytes())
    }
}

pub(crate) enum Printer {
    Client,
    File(File),
    Disabled,
}

impl Printer {
    fn open(launch: &Launch) -> Self {
        if launch.output.is_empty() || launch.output == b"-" {
            return Self::Client;
        }
        let directory = if launch.directory.is_empty() {
            std::env::var_os("HOME").unwrap_or_else(|| "/".into())
        } else {
            OsString::from_vec(launch.directory.clone())
        };
        let path = PathBuf::from(directory).join(OsString::from_vec(launch.output.clone()));
        match OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .mode(0o666)
            .open(path)
        {
            Ok(file) => Self::File(file),
            Err(error) => {
                eprintln!("Error opening terminal printer: {error}");
                Self::Disabled
            }
        }
    }

    pub fn kind(&self) -> i32 {
        match self {
            Self::Client => 1,
            Self::File(_) => 0,
            Self::Disabled => -1,
        }
    }
}

pub(crate) struct Terminal {
    pub engine: Engine,
    pub pty: Pty,
    pub pending: Vec<u8>,
    pub remote_scroll: i32,
    pub input: Queue,
    pub printer: Printer,
}

#[derive(Default)]
pub(crate) struct Screen {
    pub frame: Frame,
    pub bytes: Vec<u8>,
    /// Encoded link runs of each row as queued to a peer that negotiated ROW_LINKS; empty = none.
    pub links: Vec<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct ShellState {
    pub phase: Option<&'static str>,
    pub command_id: u64,
    pub exit_status: Option<i32>,
    pub completed_command_id: u64,
    pub completed_exit_status: Option<i32>,
}
impl ShellState {
    fn event(&mut self, marker: i32, data: &[u8]) {
        match marker as u8 {
            b'A' => self.phase = Some("prompt"),
            b'B' => self.phase = Some("input"),
            b'C' => {
                self.phase = Some("running");
                self.command_id = self.command_id.saturating_add(1);
                self.exit_status = None;
            }
            b'D' => {
                self.phase = Some("finished");
                self.exit_status = std::str::from_utf8(data)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .filter(|status| (0..=255).contains(status));
                self.completed_command_id = self.command_id;
                self.completed_exit_status = self.exit_status;
            }
            _ => {}
        }
    }
}

pub(crate) struct Tab {
    pub id: u32,
    pub output_revision: u64,
    pub shell: ShellState,
    pub output: crate::api_output::History,
    pub terminal: Option<Terminal>,
    pub title: Vec<u8>,
    pub initial_title: Vec<u8>,
    pub directory: Vec<u8>,
    /// Remote user of the SSH client in the terminal's foreground; refreshed with `directory`.
    pub ssh_user: Option<Vec<u8>>,
    next_output_directory: i64,
    pub clipboard: Vec<u8>,
    pub url: Option<Vec<u8>>,
    /// Running sidebar shortcut, encoded for catalog delivery to all views.
    pub shortcut: Option<Vec<u8>>,
    /// Pin the shortcut's foreground process so a later shell command cannot receive its stop request.
    pub shortcut_process: Option<crate::process::PinnedProcess>,
    pub colors: Option<Vec<Option<Vec<u8>>>>,
    pub mode: u32,
    pub cursor: u32,
    pub controller: Option<ClientId>,
    pub print_client: Option<ClientId>,
    pub screen: Screen,
    pub catalog: Vec<u8>,
    catalog_record: Option<worminal_protocol::worp::events::TabRecord>,
    pub catalog_pending: bool,
    pub catalog_dirty: bool,
    /// The title changed since the service last considered grouping this tab.
    pub regroup: bool,
    /// Severity of an alert by some view not yet answered by input (0 none); Service::set_attention changes it.
    pub attention: u32,
    /// Only paced output advances this deadline. An initial blank snapshot must not delay the prompt.
    pub next_output_frame: i64,
    pub pending_frame: bool,
    pub input_frame: bool,
    /// Displayed by its controller; only Service::show changes it while controlled.
    pub shown: bool,
    pub frame_reply: bool,
    /// A master daemon's tab shown here; it has no terminal of its own (see `masters`).
    pub remote: Option<crate::masters::RemoteTab>,
    /// The `WIRE_FILES` body views last received for the tab (`files`), sent again to views that subscribe.
    pub files: Option<Vec<u8>>,
    /// The folders a local tab's file sidebar expands below its directory.
    pub sidebar: crate::files::Sidebar,
}

pub(crate) enum Notice {
    Event(ClientId, worminal_protocol::worp::events::EventKind),
    Diagnostic(Vec<u8>),
}

impl Tab {
    pub fn shell(
        id: u32,
        launch: &Launch,
        restored: bool,
        client: Option<ClientId>,
        reaper: ChildReaper,
    ) -> io::Result<Self> {
        let mut tab = Self::record(
            id,
            if launch.title.is_empty() {
                b"Worminal"
            } else {
                &launch.title
            },
        );
        tab.directory = if launch.directory.is_empty() {
            std::env::var_os("HOME")
                .unwrap_or_else(|| "/".into())
                .into_vec()
        } else {
            launch.directory.clone()
        };
        if launch.arguments.len() == 5
            && launch.arguments[2] == worminal_protocol::worp::launch::SHORTCUT_SCRIPT
        {
            use std::os::unix::ffi::OsStrExt;
            let mut metadata = worminal_protocol::worp::launch::SHORTCUT_PREFIX.to_vec();
            metadata.extend_from_slice(&tab.directory);
            metadata.push(0);
            metadata.extend_from_slice(launch.arguments[4].as_os_str().as_bytes());
            tab.shortcut = Some(metadata);
        }
        tab.cursor = WORKSPACE_INITIAL_CURSOR;
        tab.controller = client;
        if launch.output == b"-" {
            tab.print_client = client;
        }
        let mut engine = core(Engine::new(launch.columns as i32, launch.rows as i32))?;
        core(engine.allow_alternate(launch.allow_alternate))?;
        if !launch.output.is_empty() {
            core(engine.control(terminal::WORMINAL_TOGGLE_PRINTER))?;
        }
        let printer = Printer::open(launch);
        let pty = Pty::spawn(launch, restored, reaper)?;
        tab.terminal = Some(Terminal {
            engine,
            pty,
            pending: Vec::new(),
            remote_scroll: 0,
            input: Queue::new(INPUT_QUEUE),
            printer,
        });
        Ok(tab)
    }

    pub(crate) fn record(id: u32, title: &[u8]) -> Self {
        Self {
            id,
            terminal: None,
            output_revision: 0,
            shell: ShellState::default(),
            output: crate::api_output::History::default(),
            title: title.to_vec(),
            initial_title: title.to_vec(),
            directory: Vec::new(),
            ssh_user: None,
            next_output_directory: 0,
            clipboard: Vec::new(),
            url: None,
            shortcut: None,
            shortcut_process: None,
            colors: None,
            mode: 0,
            cursor: 0,
            controller: None,
            print_client: None,
            screen: Screen::default(),
            catalog: Vec::new(),
            catalog_record: None,
            catalog_pending: false,
            catalog_dirty: true,
            regroup: false,
            attention: 0,
            next_output_frame: 0,
            pending_frame: false,
            input_frame: false,
            shown: false,
            frame_reply: false,
            remote: None,
            files: None,
            sidebar: crate::files::Sidebar::default(),
        }
    }

    pub fn browser(id: u32, url: Vec<u8>) -> Self {
        let mut tab = Self::record(id, b"Browser");
        tab.url = Some(url);
        tab
    }

    pub fn release(&mut self) {
        self.controller = None;
        self.shown = false;
        self.frame_reply = false;
        self.screen = Screen::default();
    }

    pub fn frame(&mut self, now: i64) -> io::Result<Option<Frame>> {
        self.terminal
            .as_mut()
            .map(|terminal| core(terminal.engine.frame(now)))
            .transpose()
    }

    pub fn refresh_directory_after_output(&mut self, now: i64) {
        if now >= self.next_output_directory {
            self.refresh_directory(now);
        }
    }

    pub fn refresh_directory(&mut self, now: i64) {
        // Output can arrive in thousands of tiny reads. Coalesce those checks,
        // but let the periodic service poll bypass this gate so it retains its
        // existing observation interval even after an early output check.
        self.next_output_directory =
            now.saturating_add(worminal_protocol::WORKSPACE_DIRECTORY_INTERVAL_NS as i64);
        let Some(terminal) = &mut self.terminal else {
            return;
        };
        let pid = terminal.pty.live_pid();
        if self.shortcut.as_deref().is_some_and(|metadata| {
            worminal_protocol::worp::launch::shortcut_status(metadata).is_none()
        }) && self.shortcut_process.is_none()
        {
            if let Some(group) = terminal
                .pty
                .fd()
                .and_then(crate::ssh::foreground_group)
                .filter(|group| *group != pid && pid > 0)
            {
                if let Ok(process) = crate::process::PinnedProcess::prepare(group) {
                    if process.live_pid() != 0 {
                        self.shortcut_process = Some(process);
                        self.catalog_dirty = true;
                    }
                }
            }
        }
        // A shell still entering its launch directory keeps the directory it was launched for.
        let bytes = if pid > 0 {
            terminal
                .pty
                .directory(pid)
                .unwrap_or_else(|| self.directory.clone())
        } else {
            Vec::new()
        };
        let ssh_user = terminal
            .pty
            .fd()
            .filter(|_| pid > 0)
            .and_then(|fd| crate::ssh::foreground_user(fd, &crate::ssh::local_user()));
        if self.directory != bytes || self.ssh_user != ssh_user {
            self.directory = bytes;
            self.ssh_user = ssh_user;
            self.catalog_dirty = true;
            self.regroup = true;
        }
        let background = terminal.pty.fd().is_some_and(|fd| {
            crate::ssh::foreground_group(fd)
                .is_some_and(|foreground| crate::jobs::background(pid, foreground))
        });
        let bit = worminal_protocol::cell::MODE_BACKGROUND_JOB;
        let next = if background {
            self.mode | bit
        } else {
            self.mode & !bit
        };
        self.catalog_dirty |= self.mode != next;
        self.mode = next;
        // A task that exits without withdrawing its OSC 9;4 progress would leave the tab busy forever.
        // The shell leads its own process group, so the shell in the foreground means nothing is running.
        if self.mode & terminal::MODE_BUSY != 0
            && terminal
                .pty
                .fd()
                .filter(|_| pid > 0)
                .and_then(crate::ssh::foreground_group)
                == Some(pid)
        {
            self.mode &= !terminal::MODE_BUSY;
            self.catalog_dirty = true;
        }
    }

    /// The name views paint for this tab.
    pub fn label(&self) -> Vec<u8> {
        if self.url.is_some() {
            return self.title.clone();
        }
        worminal_protocol::worp::events::tab_label(&self.directory, self.ssh_user.as_deref())
    }

    /// The title group: tabs of one host showing the same name. Hosts never share a group, however alike
    /// their directories look. An unnamed tab has none.
    pub fn group(&self) -> Option<(Option<&[u8]>, Vec<u8>)> {
        let label = self.label();
        let host = self.remote.as_ref().map(|remote| remote.host.as_slice());
        (!label.is_empty()).then_some((host, label))
    }

    pub fn metadata(&mut self, now: i64) -> io::Result<&[u8]> {
        if !self.catalog_dirty && !self.catalog_pending && !self.catalog.is_empty() {
            return Ok(&self.catalog);
        }
        if self
            .frame(now)?
            .is_some_and(|frame| frame.redraw_deadline != 0)
            && !self.catalog.is_empty()
        {
            self.catalog_pending = true;
            return Ok(&self.catalog);
        }
        // Native handoff metadata can expand when default palette strings are restored. Keep
        // packet/queue limits in the transport owner: oversized catalogs must not kill PTY owners.
        use worminal_protocol::worp::{
            events::{TabKind, TabRecord},
            v2_events,
        };
        let overrides = self.colors.as_deref().unwrap_or_default();
        let count = overrides
            .iter()
            .rposition(Option::is_some)
            .map_or(0, |last| last + 1);
        let record = TabRecord {
            id: self.id,
            kind: if self.url.is_some() {
                TabKind::Browser
            } else {
                TabKind::Terminal
            },
            url: self
                .url
                .clone()
                .or_else(|| {
                    (self.remote.is_some()
                        || self.shortcut_process.is_some()
                        || self
                            .shortcut
                            .as_deref()
                            .and_then(worminal_protocol::worp::launch::shortcut_status)
                            .is_some())
                    .then(|| self.shortcut.clone())
                    .flatten()
                })
                .unwrap_or_default(),
            mode: self.mode,
            cursor: self.cursor,
            title: self.title.clone(),
            directory: worminal_protocol::worp::events::directory_field(
                &self.directory,
                self.ssh_user.as_deref(),
            ),
            colors: overrides[..count]
                .iter()
                .map(|color| color.clone().unwrap_or_default())
                .collect(),
            host: self
                .remote
                .as_ref()
                .map(|remote| remote.host.clone())
                .unwrap_or_default(),
        };
        let mut buffer = Buffer::with_limit(usize::MAX);
        v2_events::encode_tab_record(&record, &mut buffer)?;
        self.catalog = buffer.into_bytes();
        self.catalog_record = Some(record);
        self.catalog_pending = false;
        self.catalog_dirty = false;
        Ok(&self.catalog)
    }

    pub fn metadata_record(
        &mut self,
        now: i64,
    ) -> io::Result<&worminal_protocol::worp::events::TabRecord> {
        self.metadata(now)?;
        Ok(self.catalog_record.as_ref().unwrap())
    }

    pub fn feed(&mut self, bytes: &[u8], now: i64) -> io::Result<Vec<Notice>> {
        if self.terminal.is_none() {
            return Ok(Vec::new());
        }
        self.output_revision = self.output_revision.saturating_add(1);
        let mut notices = Vec::new();
        if self.terminal.as_ref().unwrap().pending.len() >= 4 {
            // Native compatibility snapshots permit a larger unparsed buffer than a live UTF-8 suffix.
            let mut imported = std::mem::take(&mut self.terminal.as_mut().unwrap().pending);
            imported.extend_from_slice(bytes);
            let used = self.consume(&imported, now, &mut notices)?;
            self.terminal
                .as_mut()
                .unwrap()
                .pending
                .extend_from_slice(&imported[used..]);
            self.pending_frame = true;
            return Ok(notices);
        }
        let mut bytes = bytes;
        while !self.terminal.as_ref().unwrap().pending.is_empty() && !bytes.is_empty() {
            let terminal = self.terminal.as_mut().unwrap();
            let prefix = terminal.pending.len();
            let mut leading = [0u8; 4];
            leading[..prefix].copy_from_slice(&terminal.pending);
            terminal.pending.clear();
            let taken = (4 - prefix).min(bytes.len());
            leading[prefix..prefix + taken].copy_from_slice(&bytes[..taken]);
            let used = self.consume(&leading[..prefix + taken], now, &mut notices)?;
            self.terminal
                .as_mut()
                .unwrap()
                .pending
                .extend_from_slice(&leading[used..prefix + taken]);
            bytes = &bytes[taken..];
        }
        if self.terminal.as_ref().unwrap().pending.is_empty() {
            let used = self.consume(bytes, now, &mut notices)?;
            self.terminal
                .as_mut()
                .unwrap()
                .pending
                .extend_from_slice(&bytes[used..]);
        }
        if self.terminal.as_ref().unwrap().pending.len() >= 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "engine retained more than one UTF-8 suffix",
            ));
        }
        self.pending_frame = true;
        Ok(notices)
    }

    fn consume(&mut self, bytes: &[u8], now: i64, notices: &mut Vec<Notice>) -> io::Result<usize> {
        let mut offset = 0;
        while offset < bytes.len() {
            let (used, events) = core(
                self.terminal
                    .as_mut()
                    .unwrap()
                    .engine
                    .feed(&bytes[offset..], now),
            )?;
            notices.extend(self.effects(events, now)?);
            if used == 0 {
                break;
            }
            offset += used;
        }
        Ok(offset)
    }

    pub fn input(&mut self, bytes: &[u8], echo: bool, now: i64) -> io::Result<Vec<Notice>> {
        let Some(terminal) = &mut self.terminal else {
            return Ok(Vec::new());
        };
        let effects = core(terminal.engine.input(bytes, echo, now))?;
        self.effects(effects, now)
    }

    #[expect(clippy::too_many_lines, reason = "one arm per engine event kind")]
    pub fn effects(&mut self, events: Vec<Event>, now: i64) -> io::Result<Vec<Notice>> {
        let mut notices = Vec::new();
        for event in events {
            match event.kind {
                terminal::WORMINAL_REPLY => {
                    notices.extend(self.input(&event.data, event.flags != 0, now)?)
                }
                terminal::WORMINAL_WRITE => {
                    let terminal = self.terminal.as_mut().unwrap();
                    if terminal.input.append(&event.data).is_err() {
                        if let Some(client) = self.controller {
                            notices.push(Notice::Event(
                                client,
                                worminal_protocol::worp::events::EventKind::Error(
                                    b"PTY input queue exceeded 1 MiB; tab stopped".to_vec(),
                                ),
                            ));
                        }
                        terminal.pty.stop();
                    }
                }
                terminal::WORMINAL_TITLE => {
                    let title = if event.data.is_empty() {
                        self.initial_title.clone()
                    } else {
                        event.data
                    };
                    if self.title != title {
                        self.title = title;
                        self.catalog_dirty = true;
                    }
                }
                terminal::WORMINAL_MODE => {
                    let next = if event.argument != 0 {
                        self.mode | event.flags
                    } else {
                        self.mode & !event.flags
                    };
                    self.catalog_dirty |= next != self.mode;
                    self.mode = next;
                }
                terminal::WORMINAL_CURSOR => {
                    self.catalog_dirty |= self.cursor != event.argument as u32;
                    self.cursor = event.argument as u32;
                }
                terminal::WORMINAL_PALETTE => {
                    if let Ok(index) = usize::try_from(event.argument) {
                        if index < worminal_config::COLOR_COUNT {
                            let next = (event.flags == 0).then_some(event.data);
                            if self.colors.is_none() && next.is_some() {
                                self.colors = Some(vec![None; worminal_config::COLOR_COUNT]);
                            }
                            if let Some(colors) = &mut self.colors {
                                self.catalog_dirty |= colors[index] != next;
                                colors[index] = next;
                                if colors.iter().all(Option::is_none) {
                                    self.colors = None;
                                }
                            }
                        }
                    }
                }
                terminal::WORMINAL_PALETTE_QUERY => {
                    let number = event.argument;
                    let index = if event.flags != 0 {
                        number
                    } else {
                        match number {
                            10 => terminal::WORMINAL_DEFAULT_FOREGROUND as i32,
                            11 => terminal::WORMINAL_DEFAULT_BACKGROUND as i32,
                            12 => terminal::WORMINAL_DEFAULT_CURSOR as i32,
                            _ => -1,
                        }
                    };
                    if let Some(color) = self.color_rgb(index) {
                        let prefix = if event.flags != 0 { "4;" } else { "" };
                        let [red, green, blue] = color;
                        let reply = format!(
                            concat!("\x1b]{prefix}{number};rgb:",
                            "{red:02x}{red:02x}/{green:02x}{green:02x}/{blue:02x}{blue:02x}\x07"),
                            prefix = prefix,
                            number = number,
                            red = red,
                            green = green,
                            blue = blue
                        );
                        notices.extend(self.input(reply.as_bytes(), true, now)?);
                    }
                }
                terminal::WORMINAL_CLIPBOARD => {
                    self.clipboard = event.data;
                    if let Some(client) = self.controller {
                        notices.push(Notice::Event(
                            client,
                            worminal_protocol::worp::events::EventKind::Clipboard(
                                self.clipboard.clone(),
                            ),
                        ));
                    }
                }
                terminal::WORMINAL_SHELL => {
                    if event.argument == b'D' as i32 {
                        let marker = worminal_protocol::worp::launch::SHORTCUT_MARKER;
                        if let Some(status) = event
                            .data
                            .strip_prefix(marker)
                            .and_then(|s| s.strip_prefix(b":"))
                            .and_then(|s| std::str::from_utf8(s).ok())
                            .and_then(|s| s.parse::<u8>().ok())
                        {
                            if let Some(metadata) = &mut self.shortcut {
                                if worminal_protocol::worp::launch::shortcut_status(metadata)
                                    .is_none()
                                {
                                    metadata.push(0);
                                    metadata.extend_from_slice(status.to_string().as_bytes());
                                    self.shortcut_process = None;
                                    self.catalog_dirty = true;
                                }
                            }
                        } else if event.data == marker && self.shortcut.is_some() {
                            // A shortcut launched by the previous version carries no exit status.
                            self.shortcut = None;
                            self.shortcut_process = None;
                            self.catalog_dirty = true;
                        }
                    }
                    self.shell.event(event.argument, &event.data);
                    let engine = &mut self.terminal.as_mut().unwrap().engine;
                    self.output
                        .event(event.argument as u8, &self.shell, engine)?;
                }
                terminal::WORMINAL_NOTIFICATION => {
                    if let Some(client) = self.controller {
                        notices.push(Notice::Event(
                            client,
                            worminal_protocol::worp::events::EventKind::Notification(event.data),
                        ));
                    }
                }
                terminal::WORMINAL_BELL => {
                    if let Some(client) = self.controller {
                        notices.push(Notice::Event(
                            client,
                            worminal_protocol::worp::events::EventKind::Bell,
                        ));
                    }
                }
                terminal::WORMINAL_PRINT => {
                    let terminal = self.terminal.as_mut().unwrap();
                    match &mut terminal.printer {
                        Printer::Client => {
                            if let Some(client) = self.print_client {
                                notices.push(Notice::Event(
                                    client,
                                    worminal_protocol::worp::events::EventKind::Print(event.data),
                                ));
                            }
                        }
                        Printer::File(file) => {
                            if let Err(error) = file.write_all(&event.data) {
                                notices.push(Notice::Diagnostic(
                                    format!("Error writing terminal printer: {error}").into_bytes(),
                                ));
                                terminal.printer = Printer::Disabled;
                            }
                        }
                        Printer::Disabled => {}
                    }
                }
                terminal::WORMINAL_DIAGNOSTIC => notices.push(Notice::Diagnostic(event.data)),
                _ => {}
            }
        }
        Ok(notices)
    }

    fn color_rgb(&self, index: i32) -> Option<[u8; 3]> {
        let index = usize::try_from(index).ok()?;
        let default = worminal_config::get().colors.get(index)?.as_deref();
        let override_value = self
            .colors
            .as_ref()
            .and_then(|colors| colors[index].as_deref());
        let name = override_value.or_else(|| default.map(str::as_bytes))?;
        if name.first() != Some(&b'#') || name.len() < 7 {
            return None;
        }
        let mut color = [0; 3];
        for (index, output) in color.iter_mut().enumerate() {
            *output = u8::from_str_radix(
                std::str::from_utf8(&name[1 + index * 2..3 + index * 2]).ok()?,
                16,
            )
            .ok()?;
        }
        Some(color)
    }

    pub fn transport(&self) -> TransportState {
        let terminal = self.terminal.as_ref().unwrap();
        let mut state = TransportState {
            pending_bytes: terminal.pending.len() as i32,
            ..Default::default()
        };
        state.pending[..terminal.pending.len()].copy_from_slice(&terminal.pending);
        state.output_kind = terminal.printer.kind();
        state.remote_scroll = terminal.remote_scroll;
        state
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
