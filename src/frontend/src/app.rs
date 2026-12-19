//! Native Rust terminal application using the shared Worp contract. Closing views leaves shells running.
use crate::{
    fonts::Fonts,
    paint::Palette,
    terminal::{Action, Terminal},
};
use gtk::{gdk, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::OsString,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use worminal_engine::input::Encoded;
use worminal_protocol::cell::MODE_BUSY;
use worminal_protocol::worp::{
    commands::CommandKind,
    events::{Catalog, Event, EventKind, TabKind},
};
use worminal_protocol::*;
use worminal_workspace::socket;

#[path = "app_bookmarks.rs"]
mod bookmarks;
#[path = "app_browser.rs"]
mod browser_views;
#[path = "app_chrome.rs"]
mod chrome;
#[path = "app_layout.rs"]
mod layout_state;
#[path = "app_links.rs"]
mod links;
#[path = "notifications.rs"]
mod notifications;
#[path = "app_open.rs"]
mod open;
#[path = "app_shortcuts.rs"]
mod shortcuts;
#[path = "app_panel.rs"]
mod side_panel;
#[path = "app_split.rs"]
mod split;
#[path = "app_update_fences.rs"]
mod update_fences;

thread_local! { static WINDOWS: RefCell<Vec<Rc<App>>> = const { RefCell::new(Vec::new()) }; }
use config::Config;
#[path = "app_broker.rs"]
mod broker;
#[path = "app_config.rs"]
mod config;
#[path = "app_upgrade.rs"]
mod upgrade;
#[path = "app_window_state.rs"]
mod window_state;
pub(crate) use upgrade::prepare_runtime;

fn history_store() -> worminal_workspace::bookmarks::Bookmarks {
    worminal_workspace::bookmarks::Bookmarks::new(
        worminal_config::state_home().join("worminal/directory-history.yaml"),
    )
}
fn scope() -> Vec<u8> {
    std::env::var_os("WORMINAL_SHARED_SOCKET_SCOPE")
        .unwrap_or_default()
        .into_encoded_bytes()
}
fn uid() -> io::Result<u32> {
    // Socket scopes use the real UID, matching the C clients.
    let status = std::fs::read_to_string("/proc/self/status")?;
    status
        .lines()
        .find(|line| line.starts_with("Uid:"))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| io::Error::other("cannot read user identity"))
}
fn connect() -> io::Result<UnixStream> {
    socket::connect(uid()?, &scope())
}
fn ensure() -> io::Result<()> {
    if connect().is_ok() {
        return Ok(());
    }
    let daemon = std::env::current_exe()?.with_file_name("worminald");
    // posix_spawn is safe after GTK initialization; subsequent windows/reconnects only connect.
    let child = crate::startup::daemon(&daemon)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if connect().is_ok() {
            return Ok(());
        }
        match child.try_recv() {
            Ok(result) => {
                result?;
                return connect().map(|_| ());
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return connect().map(|_| ()),
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if Instant::now() >= deadline {
            // A slow service may already own restored shells. Leave it running instead of killing unknown live state.
            return Err(io::Error::other("daemon startup timed out"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
struct Connection {
    socket: UnixStream,
    decoder: Decoder,
    output: VecDeque<Vec<u8>>,
    offset: usize,
    bytes: usize,
}
impl Connection {
    fn new() -> io::Result<Self> {
        let socket = connect()?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            decoder: Decoder::default(),
            output: VecDeque::new(),
            offset: 0,
            bytes: 0,
        })
    }
    fn queue(&mut self, packet: Packet) -> io::Result<()> {
        let bytes = packet.encode()?;
        if bytes.len() > (WORKSPACE_CLIENT_QUEUE_BYTES as usize).saturating_sub(self.bytes) {
            return Err(io::Error::other("frontend output queue is full"));
        }
        self.bytes += bytes.len();
        self.output.push_back(bytes);
        self.flush()
    }
    fn flush(&mut self) -> io::Result<()> {
        let mut budget = WORKSPACE_IO_BYTES as usize;
        while let Some(front) = self.output.front() {
            if budget == 0 {
                break;
            }
            match self
                .socket
                .write(&front[self.offset..front.len().min(self.offset + budget)])
            {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    self.offset += count;
                    self.bytes -= count;
                    budget -= count;
                    if self.offset == front.len() {
                        self.output.pop_front();
                        self.offset = 0;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    fn read(&mut self) -> io::Result<Vec<Packet>> {
        let mut result = Vec::new();
        let mut bytes = [0; WORKSPACE_IO_BYTES as usize];
        for _ in 0..4 {
            match self.socket.read(&mut bytes) {
                Ok(0) => {
                    if result.is_empty() {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    break;
                }
                Ok(count) => {
                    let mut input = &bytes[..count];
                    while !input.is_empty() {
                        let (used, packet) = self.decoder.push(input)?;
                        input = &input[used..];
                        if let Some(packet) = packet {
                            result.push(packet);
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(result)
    }
}
/// A window's connection to this machine's daemon plus the handshake state that belongs to it. It is the
/// window's only link: master tabs are the daemon's, named by its own tab ids.
struct Link {
    connection: RefCell<Option<Connection>>,
    reader: RefCell<Option<glib::SourceId>>,
    writer: RefCell<Option<glib::SourceId>>,
    reconnect: RefCell<Option<glib::SourceId>>,
    retry_delay: Cell<Duration>,
    initial_claim: Cell<bool>,
    open_if_empty: Cell<bool>,
    update_fences: RefCell<update_fences::Fences>,
    catalog_tabs: RefCell<Vec<u32>>,
    pending_tabs: Cell<u32>,
    requested: Cell<u32>,
    features: Cell<u32>,
}
impl Link {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            connection: RefCell::new(None),
            reader: RefCell::new(None),
            writer: RefCell::new(None),
            reconnect: RefCell::new(None),
            retry_delay: Cell::new(links::RETRY_INITIAL),
            initial_claim: Cell::new(true),
            open_if_empty: Cell::new(false),
            update_fences: RefCell::new(update_fences::Fences::default()),
            catalog_tabs: RefCell::new(Vec::new()),
            pending_tabs: Cell::new(0),
            requested: Cell::new(0),
            features: Cell::new(0),
        })
    }
    fn settled(&self) -> bool {
        !self.initial_claim.get()
            && self.pending_tabs.get() == 0
            && self
                .connection
                .borrow()
                .as_ref()
                .is_some_and(|connection| connection.output.is_empty())
    }
    fn clear(&self) {
        for source in [&self.reader, &self.writer, &self.reconnect] {
            if let Some(source) = source.borrow_mut().take() {
                source.remove();
            }
        }
        self.connection.borrow_mut().take();
        self.update_fences.borrow_mut().disconnected();
    }
}
#[derive(Clone)]
struct Page {
    id: u32,
    widget: gtk::Widget,
    label: gtk::Label,
    terminal: Option<Terminal>,
    palette: Rc<RefCell<Palette>>,
    title: String,
    directory: PathBuf,
    /// Remote user while an SSH client is in the terminal's foreground.
    ssh_user: Option<String>,
    /// The master daemon that owns the tab; `None` on this machine.
    host: Option<String>,
    /// A task in the terminal reports progress (OSC 9;4), as an agent does while it works.
    busy: bool,
    background_job: bool,
    browser: bool,
    url: String,
    view: Rc<RefCell<Option<crate::browser::Browser>>>,
    /// The latest directory listing, shown in the pane's file sidebar while the tab is selected.
    files: Option<Rc<worminal_protocol::worp::events::FileList>>,
}
struct Record {
    id: u32,
    browser: bool,
    url: String,
    mode: u32,
    cursor: u32,
    title: String,
    directory: PathBuf,
    ssh_user: Option<String>,
    host: Option<String>,
    colors: Vec<String>,
}
fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.split(|byte| *byte == 0).next().unwrap()).into_owned()
}
struct App {
    state_id: u32,
    window: gtk::Window,
    panes: split::Panes,
    notifications: RefCell<notifications::Notifications>,
    notification_desktop: Rc<notifications::Desktop>,
    status: gtk::Label,
    browser_hover: gtk::Label,
    browser_hover_id: Cell<Option<u32>>,
    status_deadline: Cell<Option<Instant>>,
    config: Config,
    fonts: Rc<RefCell<Fonts>>,
    pages: RefCell<Vec<Page>>,
    shortcuts: RefCell<Vec<(PathBuf, String, Option<String>, u32, Option<u8>)>>,
    active: Cell<u32>,
    syncing: Cell<bool>,
    primary: Rc<Link>,
    /// A master attached without a terminal to open: its first listed tab is selected. Tabs arriving any
    /// other way never move the selection.
    awaited: RefCell<Option<String>>,
    closing: Cell<bool>,
    replacing: Cell<bool>,
    handoff_frozen: Cell<bool>,
    close_after_update: Cell<bool>,
    replacement_frame: Cell<bool>,
    defer_navigation: Cell<bool>,
    geometry_pending: Cell<bool>,
    early_keys: RefCell<VecDeque<gdk::EventKey>>,
    /// The side panel over the panes; hidden until it is opened.
    panel: crate::panel::SidePanel,
    /// The file view displayed in the same sidebar as the panel.
    files: std::cell::OnceCell<crate::file_sidebar::FileSidebar>,
    /// The saved bookmarks as last read, for the stars on the tab strip.
    bookmarks: RefCell<Vec<worminal_workspace::bookmarks::Bookmark>>,
}
impl App {
    fn print(&self, bytes: &[u8]) -> io::Result<()> {
        let mut output = &*self.config.stream;
        output.write_all(bytes)?;
        output.flush()
    }
    /// Masters belong to the daemon: a `--master` launch attaches the host there, and the active window,
    /// or a new one when there is none, follows its tabs. Every window already shows every master's tabs.
    fn launch(mut config: Config) -> io::Result<Rc<Self>> {
        let master = config.master.take();
        // `--master HOST` opens a terminal there, as `worminal` does here; `--attach` only shows its tabs.
        let launch = match &master {
            Some(_) if !config.attach => Some(Box::new(
                worminal_protocol::worp::launch::Launch::decode(&config.launch()?)?,
            )),
            _ => None,
        };
        if let Some(master) = &master {
            let target = WINDOWS.with(|windows| {
                let windows = windows.borrow();
                windows
                    .iter()
                    .find(|app| !app.closing.get() && app.window.is_active())
                    .or_else(|| windows.iter().rev().find(|app| !app.closing.get()))
                    .cloned()
            });
            if let Some(target) = target {
                target.attach_master(master, launch);
                target.window.present();
                return Ok(target);
            }
            // The window is for the master's tabs; it starts no local shell.
            config.attach = true;
        }
        // Ordinary windows are additional views of the existing workspace. Explicit launches still
        // create their requested terminal or browser.
        if master.is_none()
            && config.command.is_empty()
            && config.line.is_empty()
            && config.browser_url.is_none()
            && WINDOWS.with(|windows| windows.borrow().iter().any(|app| !app.closing.get()))
        {
            config.attach = true;
        }
        let app = Self::open(config)?;
        if let Some(master) = &master {
            app.attach_master(master, launch);
        }
        app.copy_split();
        Ok(app)
    }
    fn open(config: Config) -> io::Result<Rc<Self>> {
        Self::open_mode(config, false)
    }
    fn replacement_window(config: &Config) -> gtk::Window {
        if let Some(class) = &config.class {
            gdk::set_program_class(class);
        }
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        if let Some(name) = &config.name {
            window.set_widget_name(name);
        }
        window.set_title(&config.title);
        window.set_default_size(1000, 600);
        window.set_resizable(!config.fixed);
        crate::wsl_frame::style(window)
    }
    pub(super) fn open_mode(config: Config, staged: bool) -> io::Result<Rc<Self>> {
        // New launches may arrive in an existing GTK owner after service loss. The shared
        // posix_spawn boundary can recover the service here without GUI-process fork hooks.
        if !staged {
            ensure()?;
        }
        let window = Self::replacement_window(&config);
        // Zoom is shared by every window of this process, so a window opened later starts at the same size.
        let zoom = upgrade::windows()
            .first()
            .map_or(config.zoom, |app| app.fonts.borrow().zoom());
        let fonts = Rc::new(RefCell::new(Fonts::new(config.font.clone(), zoom)));
        let status = crate::status_strip::label();
        let panes = split::Panes::new();
        let panel = crate::panel::SidePanel::new(panes.widget(), fonts.clone());
        let body = gtk::Overlay::new();
        body.add(panel.widget());
        let browser_hover = crate::status_strip::label();
        browser_hover.set_halign(gtk::Align::Start);
        browser_hover.set_max_width_chars(80);
        // Every bottom message floats over the panes: showing one never resizes or reflows them.
        let ribbon = crate::status_strip::ribbon(&[&status, &browser_hover]);
        body.add_overlay(&ribbon);
        body.set_overlay_pass_through(&ribbon, true);
        chrome::outline(&window, &body);
        let app = Rc::new(Self {
            state_id: window_state::next_id()?,
            fonts,
            notifications: RefCell::default(),
            notification_desktop: Rc::default(),
            config,
            window,
            panes,
            status,
            browser_hover,
            browser_hover_id: Cell::new(None),
            status_deadline: Cell::new(None),
            pages: RefCell::new(Vec::new()),
            shortcuts: RefCell::new(Vec::new()),
            active: Cell::new(0),
            syncing: Cell::new(false),
            primary: Link::new(),
            awaited: RefCell::new(None),
            closing: Cell::new(false),
            replacing: Cell::new(staged),
            handoff_frozen: Cell::new(false),
            close_after_update: Cell::new(false),
            replacement_frame: Cell::new(false),
            defer_navigation: Cell::new(staged),
            geometry_pending: Cell::new(true),
            early_keys: RefCell::new(VecDeque::new()),
            panel,
            files: std::cell::OnceCell::new(),
            bookmarks: RefCell::new(bookmarks::load()),
        });
        app.initialize_file_sidebar();
        app.start_panes();
        app.begin_restore(staged);
        app.window.connect_key_press_event(
            glib::clone!(@weak app => @default-return glib::Propagation::Proceed,
            move |_, event| app.shortcut(event).into()),
        );
        app.window.connect_focus_in_event(glib::clone!(@weak app => @default-return glib::Propagation::Proceed,
            move |_, _| {
                if !app.replacing.get() && app.pages.borrow().iter().any(|page| page.id == app.active.get() && page.browser) {
                    app.claim_browser(app.active.get());
                }
                app.reload_bookmarks();
                glib::Propagation::Proceed
            }));
        app.window.connect_is_active_notify(|window| {
            if window.is_active() {
                window.set_urgency_hint(false);
            }
            window_state::changed();
        });
        app.window.connect_delete_event(
            glib::clone!(@weak app => @default-return glib::Propagation::Proceed, move |_, _| {
                if app.handoff_frozen.get() || app.replacing.get() {
                    app.close_after_update.set(true);
                    return glib::Propagation::Stop;
                }
                app.flush_layout();
                app.release_browsers(); glib::Propagation::Proceed
            }),
        );
        app.window
            .connect_destroy(glib::clone!(@weak app => move |_| {
                app.closing.set(true); app.clear_connection();
                WINDOWS.with(|windows| { let mut windows = windows.borrow_mut();
                    let previous = windows.len();
                    windows.retain(|owner| !Rc::ptr_eq(owner, &app));
                    if windows.len() != previous && windows.is_empty() { gtk::main_quit(); } });
                window_state::changed();
            }));
        if let Err(error) = app.establish(!app.config.attach) {
            app.window.close();
            return Err(error);
        }
        WINDOWS.with(|windows| windows.borrow_mut().push(app.clone()));
        window_state::changed();
        if !staged {
            crate::graphics_ffi::show_window(&app.window);
        }
        Ok(app)
    }
    /// Whether anything floats over terminal cells, so a terminal must not paint around GTK.
    fn overlaid(&self) -> bool {
        self.status.is_visible() || self.browser_hover.is_visible() || self.dragging_over_panes()
    }
    fn message(&self, message: Option<&str>) {
        self.status_deadline.set(None);
        self.status.set_text(message.unwrap_or(""));
        self.status.set_visible(message.is_some());
    }
    fn timed_message(self: &Rc<Self>, message: &str, duration: Duration) {
        self.message(Some(message));
        let deadline = Instant::now() + duration;
        self.status_deadline.set(Some(deadline));
        let app = Rc::downgrade(self);
        glib::timeout_add_local_once(duration, move || {
            if let Some(app) = app
                .upgrade()
                .filter(|app| app.status_deadline.get() == Some(deadline))
            {
                app.message(None);
            }
        });
    }
    fn terminal(&self, id: u32) -> Option<Terminal> {
        self.pages
            .borrow()
            .iter()
            .find(|page| page.id == id)
            .and_then(|page| page.terminal.clone())
    }
    fn show_title(&self, id: u32) {
        let title = self
            .pages
            .borrow()
            .iter()
            .find(|page| page.id == id)
            .map(|page| page.title.clone());
        if let Some(title) = title {
            self.window.set_title(&title);
        }
    }
    fn activate(self: &Rc<Self>, id: u32) {
        self.clear_browser_hover();
        self.active.set(id);
        self.show_page(id);
        self.show_title(id);
        if self.replacing.get() {
            self.refresh_tabs();
            window_state::changed_soon();
            return;
        }
        if let Some(terminal) = self.terminal(id) {
            self.fit_geometry(&terminal);
            self.present(true);
            terminal.select();
            terminal.widget().grab_focus();
        } else {
            self.claim_browser(id);
        }
        self.refresh_tabs();
        window_state::changed_soon();
    }
    /// Fade the tab here and, as it rises, in the daemon's other views until input answers it.
    fn alert(self: &Rc<Self>, id: u32, severity: u32) {
        if let Some(severity) = self.strip_of(id).alert(id, severity) {
            if self.features() & WIRE_FEATURE_ATTENTION != 0 {
                self.send(id, CommandKind::Attention(severity));
            }
        }
    }
    fn action(self: &Rc<Self>, id: u32, action: Action) {
        if self.replacing.get() {
            return;
        }
        match action {
            Action::Send(kind) => self.send(id, kind),
            Action::Input(kind, encoded) => {
                // Keys, paste and mouse reports answer a bell; focus reports use FocusState.
                if matches!(encoded, Encoded::Input(_)) {
                    self.strip_of(id).answer(id);
                }
                let semantic = self.features() & WIRE_FEATURE_INPUT != 0;
                self.send(id, if semantic { kind } else { encoded.command() })
            }
            Action::Claim => self.claim(id),
            Action::CycleTab(previous) => self.cycle_tab(previous, false),
            Action::Resized(cols, rows) if !self.syncing.get() && self.is_visible(id) => {
                if let Some(terminal) = self.terminal(id) {
                    self.fit_geometry(&terminal);
                }
                if self
                    .terminal(id)
                    .is_some_and(|terminal| terminal.live() || self.window.is_active())
                {
                    self.send(
                        id,
                        CommandKind::Resize {
                            columns: cols,
                            rows,
                        },
                    );
                }
            }
            Action::Print(bytes) => {
                if let Err(error) = self.print(&bytes) {
                    self.message(Some(&error.to_string()));
                }
            }
            Action::Error(message) => self.message(Some(&message)),
            _ => {}
        }
    }
    fn event(self: &Rc<Self>, event: Event) -> io::Result<()> {
        let link = &self.primary;
        match &event.kind {
            EventKind::Capabilities(bits) => link.features.set(*bits),
            EventKind::Catalog(catalog) => self.catalog(catalog)?,
            EventKind::Created => {
                link.requested.set(event.tab);
                link.pending_tabs
                    .set(link.pending_tabs.get().saturating_sub(1));
            }
            EventKind::ServiceInfo(_) => {
                link.update_fences.borrow_mut().acknowledge();
            }
            EventKind::Reply(reply) if !reply.success => self.message(Some(&reply.json)),
            EventKind::Error(bytes) => {
                // A refused request, such as an open on a disconnected master, will never be created.
                link.pending_tabs
                    .set(link.pending_tabs.get().saturating_sub(1));
                self.message(Some(&text(bytes)));
            }
            // The daemon's own news, such as a master whose version sync failed, is for the desktop.
            EventKind::Notification(bytes) if event.tab == 0 => {
                self.message(Some(&text(bytes)));
                if upgrade::windows()
                    .first()
                    .is_some_and(|first| Rc::ptr_eq(first, self))
                {
                    upgrade::alert(&text(bytes));
                }
            }
            EventKind::Released => {
                if let Some(terminal) = self.terminal(event.tab) {
                    terminal.release();
                }
            }
            EventKind::Notification(bytes) => self.notify(event.tab, bytes),
            EventKind::Files(list) => self.show_files(event.tab, list),
            EventKind::Bell => {
                self.window.error_bell();
                let severity = self.strip_of(event.tab).ring(event.tab);
                self.alert(event.tab, severity);
                if !self.window.is_active() {
                    self.window.set_urgency_hint(true);
                }
            }
            EventKind::Attention(severity) => {
                if *severity > 0 {
                    self.strip_of(event.tab).alert(event.tab, *severity);
                } else {
                    self.strip_of(event.tab).answer(event.tab);
                }
            }
            EventKind::Print(bytes) => self.print(bytes)?,
            EventKind::Clipboard(bytes) => {
                if self
                    .terminal(event.tab)
                    .is_some_and(|terminal| terminal.live())
                {
                    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text(bytes));
                }
            }
            _ => {
                if let Some(terminal) = self.terminal(event.tab) {
                    terminal.event(&event, self.overlaid())?;
                    if matches!(event.kind, EventKind::FrameFinish)
                        && event.tab == self.active.get()
                    {
                        self.replacement_frame.set(true);
                    }
                }
            }
        }
        Ok(())
    }
    /// A tab's page, appended to `notebook`; the catalog fills in its title, palette and modes.
    fn new_page(
        self: &Rc<Self>,
        id: u32,
        browser: bool,
        url: &str,
        notebook: &gtk::Notebook,
    ) -> io::Result<Page> {
        let palette = Rc::new(RefCell::new(Palette::default()));
        let terminal = if browser {
            None
        } else {
            let weak = Rc::downgrade(self);
            Some(Terminal::new(
                self.config.columns,
                self.config.rows,
                self.fonts.clone(),
                palette.clone(),
                move |action| {
                    if let Some(app) = weak.upgrade() {
                        app.action(id, action);
                    }
                },
            )?)
        };
        let widget: gtk::Widget = if let Some(terminal) = &terminal {
            // A split moves the terminal out of its page and back, so the page owns a wrapper.
            let wrapper = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            wrapper.pack_start(terminal.widget(), true, true, 0);
            wrapper.upcast()
        } else {
            browser_views::placeholder(
                glib::clone!(@weak self as app => move || app.claim_browser(id)),
            )
            .upcast()
        };
        let page = Page {
            id,
            widget,
            label: gtk::Label::new(None),
            terminal,
            palette,
            title: String::new(),
            directory: PathBuf::new(),
            ssh_user: None,
            host: None,
            busy: false,
            background_job: false,
            browser,
            url: url.to_owned(),
            view: Rc::new(RefCell::new(None)),
            files: None,
        };
        self.pages.borrow_mut().push(page.clone());
        notebook.append_page(&page.widget, Some(&page.label));
        page.widget.show_all();
        page.label.show();
        Ok(page)
    }
    #[expect(
        clippy::too_many_lines,
        reason = "catalog import applies tab, focus and title changes in one pass"
    )]
    fn catalog(self: &Rc<Self>, catalog: &Catalog) -> io::Result<()> {
        use std::os::unix::ffi::OsStringExt;
        *self.shortcuts.borrow_mut() = catalog
            .tabs
            .iter()
            .filter_map(|tab| {
                let bytes = tab
                    .url
                    .strip_prefix(worminal_protocol::worp::launch::SHORTCUT_PREFIX)?;
                let separator = bytes.iter().position(|byte| *byte == 0)?;
                let directory = &bytes[..separator];
                let name_and_status = &bytes[separator + 1..];
                let name = name_and_status.split(|byte| *byte == 0).next()?;
                Some((
                    PathBuf::from(OsString::from_vec(directory.to_vec())),
                    String::from_utf8(name.to_vec()).ok()?,
                    (!tab.host.is_empty()).then(|| text(&tab.host)),
                    tab.id,
                    worminal_protocol::worp::launch::shortcut_status(&tab.url),
                ))
            })
            .collect();
        let link = self.primary.clone();
        let closed = catalog.closed;
        let fallback = catalog.fallback;
        let mut records = Vec::new();
        for tab in &catalog.tabs {
            // A master's browser tabs belong to the windows on that master's display.
            if !tab.host.is_empty() && tab.kind == TabKind::Browser {
                continue;
            }
            // Paths preserve raw filename bytes; painted labels alone use lossy Unicode.
            use std::os::unix::ffi::OsStringExt;
            let (directory, ssh_user) =
                worminal_protocol::worp::events::split_directory_field(&tab.directory);
            let directory = directory.to_vec();
            records.push(Record {
                id: tab.id,
                browser: tab.kind == TabKind::Browser,
                url: text(&tab.url),
                mode: tab.mode,
                cursor: tab.cursor,
                title: text(&tab.title),
                directory: PathBuf::from(OsString::from_vec(directory)),
                ssh_user: ssh_user.map(text),
                host: (!tab.host.is_empty()).then(|| text(&tab.host)),
                colors: tab.colors.iter().map(|color| text(color)).collect(),
            });
        }
        *link.catalog_tabs.borrow_mut() = catalog.tabs.iter().map(|tab| tab.id).collect();
        let reconnected = link.down();
        link.retry_delay.set(links::RETRY_INITIAL);
        let initial_claim = link.initial_claim.replace(false);
        if initial_claim && link.open_if_empty.replace(false) && open::needs_local_tab(&records) {
            // A daemon can outlive every window. Inspect its catalog before creating the first shell.
            self.open_terminal(0, None, Vec::new());
        }
        let mut replaced_active = false;
        self.syncing.set(true);
        let obsolete: Vec<_> = self
            .pages
            .borrow()
            .iter()
            .filter(|page| {
                !records
                    .iter()
                    .any(|record| record.id == page.id && record.browser == page.browser)
            })
            .cloned()
            .collect();
        let homes = self.homes(&obsolete);
        // Capture the painted order before removing pages: pins and pane membership can differ
        // from the daemon's global order, so its fallback is not necessarily the visible neighbor.
        let previous_tabs = homes.of(self.active.get()).map(|pane| self.tabs_of(&pane));
        for page in obsolete {
            replaced_active |= page.id == self.active.get();
            if let Some(pane) = self.pane_of(page.id) {
                if let Some(index) = pane.notebook.page_num(&page.widget) {
                    pane.notebook.remove_page(Some(index));
                }
            }
            self.pages
                .borrow_mut()
                .retain(|current| current.id != page.id);
        }
        browser_views::release_unused_profile();
        for record in &records {
            let existing = self
                .pages
                .borrow()
                .iter()
                .find(|page| page.id == record.id)
                .cloned();
            // Catalog updates carry observed directory changes; do not re-record unchanged tabs on every update.
            let changed = existing.as_ref().is_none_or(|page| {
                page.directory != record.directory
                    || page.ssh_user != record.ssh_user
                    || page.host != record.host
            });
            if changed && !record.browser {
                if let Some(target) = worminal_workspace::bookmarks::Target::terminal(
                    &record.directory,
                    record.ssh_user.is_some(),
                    record.host.clone(),
                ) {
                    if let Err(error) = history_store().record_recent(target) {
                        eprintln!("worminal: directory history: {error}");
                    } else {
                        self.refresh_panel();
                    }
                }
            }
            let page = if let Some(page) = existing {
                page
            } else {
                let notebook = homes
                    .of(record.id)
                    .map_or_else(|| self.notebook(), |pane| pane.notebook.clone());
                self.new_page(record.id, record.browser, &record.url, &notebook)?
            };
            let mut palette_changed = false;
            // The catalog lists overrides only through the last one; later entries are defaults.
            for index in 0..worminal_config::COLOR_COUNT {
                let color = record.colors.get(index).filter(|color| !color.is_empty());
                palette_changed |= page
                    .palette
                    .borrow_mut()
                    .set(index, color.map(String::as_str));
            }
            if let Some(terminal) = &page.terminal {
                terminal.configure(record.mode, record.cursor, palette_changed);
            }
            if record.browser {
                if palette_changed {
                    if let Some(view) = page.view.borrow().as_ref() {
                        view.background(page.palette.borrow().color(259));
                    }
                }
                self.browser_metadata(record);
            }
            page.widget.set_tooltip_text(if record.browser {
                Some(worminal_workspace::browser_target::display_url(&record.url))
            } else {
                None
            });
            if let Some(page) = self
                .pages
                .borrow_mut()
                .iter_mut()
                .find(|page| page.id == record.id)
            {
                if !record.browser || page.title.is_empty() {
                    page.title = record.title.clone();
                }
                page.directory = record.directory.clone();
                page.ssh_user = record.ssh_user.clone();
                page.host = record.host.clone();
                page.busy = record.mode & MODE_BUSY != 0;
                page.background_job =
                    record.mode & worminal_protocol::cell::MODE_BACKGROUND_JOB != 0;
            }
        }
        {
            let mut pages = self.pages.borrow_mut();
            // The daemon's catalog owns tab order. Update the collection before painting or hit testing it.
            let order: std::collections::HashMap<_, _> = records
                .iter()
                .enumerate()
                .map(|(position, record)| (record.id, position))
                .collect();
            pages.sort_by_key(|page| order.get(&page.id).copied());
        }
        self.reorder_panes();
        let collapsed = self.collapse();
        if collapsed {
            self.rebuild();
        }
        self.syncing.set(false);
        self.show_sidebar(&self.focused_pane());
        let requested = link.requested.replace(0);
        let active = self.active.get();
        // Tabs that appear never move the selection unless the user asked for their master.
        let followed = self.follow_master(&records);
        let mut chosen = if requested != 0 {
            requested
        } else if let Some(followed) = followed {
            followed
        } else if records.iter().any(|record| record.id == active) {
            active
        } else if let Some(successor) = previous_tabs.as_ref().and_then(|tabs| {
            let remaining: Vec<_> = records.iter().map(|record| record.id).collect();
            split::successor(tabs, active, &remaining)
        }) {
            successor
        } else if records.iter().any(|record| record.id == fallback) {
            fallback
        } else {
            records.first().map_or(0, |record| record.id)
        };
        if chosen == 0 {
            chosen = self.pages.borrow().first().map_or(0, |page| page.id);
        }
        let page = self
            .pages
            .borrow()
            .iter()
            .find(|page| page.id == chosen)
            .cloned();
        if let Some(page) = page {
            self.clear_message();
            // Reclaim terminal controllers after reconnect, but preserve the existing local browser owner.
            // A mirror must not pull its live DOM into another window just because its socket was replaced.
            let changed = self.active.get() != chosen
                || requested != 0
                || replaced_active
                || (initial_claim && (!page.browser || page.view.borrow().is_some()));
            self.syncing.set(true);
            self.show_page(page.id);
            self.syncing.set(false);
            if changed {
                self.activate(chosen);
            } else {
                self.window.set_title(&page.title);
            }
        } else if closed != 0 && self.awaited.borrow().is_none() && link.pending_tabs.get() == 0 {
            // A window still waiting for a master's tabs keeps open while the other hosts' tabs close.
            self.window.close();
        } else {
            self.message(Some("No tabs. Ctrl+Shift+T opens a terminal."));
        }
        self.restore_layout(reconnected, requested);
        self.present(false);
        self.show_visible_browsers();
        let early: Vec<_> = self.early_keys.borrow_mut().drain(..).collect();
        for event in early {
            if self.closing.get() {
                break;
            }
            if !self.shortcut(&event) {
                if let Some(terminal) = self.terminal(self.active.get()) {
                    terminal.key(&event);
                }
            }
        }
        self.refresh_tabs();
        window_state::changed();
        Ok(())
    }
}
pub fn run() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().collect();
    run_with_listener(arguments, None, true)
}
pub(crate) fn run_with_listener(
    arguments: Vec<std::ffi::OsString>,
    listener: Option<std::os::unix::net::UnixListener>,
    candidate: bool,
) -> io::Result<()> {
    if worminal_workspace::ssh::is_askpass(&arguments) {
        return crate::askpass::run(&arguments[1]);
    }
    if arguments.len() == 3 && arguments[1] == "--replace-owner" {
        return upgrade::receive(&arguments[2], candidate);
    }
    worminal_workspace::command_host::proxy_to_daemon(&arguments)?;
    let request = worminal_workspace::broker::Request::capture(arguments)?;
    if worminal_workspace::broker::is_bookmark(&request.args)? {
        return match broker::forward(&request)? {
            None => Ok(()),
            Some(_) => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "No connected GUI owner",
            )),
        };
    }
    let config = Config::parse(&request, candidate)?;
    crate::browser::configure_profile(candidate)?;
    let listener = match listener {
        Some(listener) => listener,
        None => match broker::forward(&request)? {
            Some(listener) => listener,
            None => return Ok(()),
        },
    };
    glib::set_prgname(Some("worminal"));
    gtk::init().map_err(|error| io::Error::other(format!("cannot open display: {error}")))?;
    let _window_state = window_state::start();
    App::launch(config)?;
    let broker = broker::serve(listener, candidate)?;
    let _updater = upgrade::watch(broker, candidate)?;

    gtk::main();
    Ok(())
}
