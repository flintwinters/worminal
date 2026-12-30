//! Candidate windows reconcile to the frozen donor snapshot while reusing unchanged warm links.
use super::*;

struct Prepared {
    id: u32,
    configuration: Vec<u8>,
    app: Rc<App>,
    view: gui_handoff::Presentation,
    arrangement: Vec<u8>,
    sidebar: worminal_workspace::sidebar_state::Sidebar,
    selections: Vec<gui_handoff::TerminalSelection>,
    desktop: u32,
}
impl Prepared {
    fn apply_desktop(&self) {
        if self.desktop != gui_handoff::NO_DESKTOP {
            crate::graphics_ffi::move_to_desktop(&self.app.window, self.desktop);
        }
    }
}
pub(super) struct Candidate {
    windows: Vec<Prepared>,
    catalogs: Vec<UpdateBarrier>,
}
impl Candidate {
    pub(super) fn new() -> Self {
        Self {
            windows: Vec::new(),
            catalogs: Vec::new(),
        }
    }
    pub(super) fn reconcile(&mut self, states: Vec<Window>, candidate: bool) -> io::Result<()> {
        let mut prepared = Vec::new();
        for state in states {
            let configuration = gui_handoff::configuration(std::slice::from_ref(&state))?;
            let app = if let Some(index) = self
                .windows
                .iter()
                .position(|old| old.id == state.id && old.configuration == configuration)
            {
                self.windows.remove(index).app
            } else {
                open(&state, candidate)?
            };
            app.close_after_update
                .set(state.flags & gui_handoff::CLOSE_REQUESTED != 0);
            apply(&app, state.presentation());
            prepared.push(Prepared {
                id: state.id,
                configuration,
                app,
                view: state.presentation(),
                arrangement: state.arrangement,
                sidebar: state.sidebar,
                selections: state.selections,
                desktop: state.desktop,
            });
        }
        // Create all replacements before retiring provisional windows, including when every
        // original window closed during warm-up. GTK must never see an intermediate empty owner.
        for old in self.windows.drain(..) {
            unsafe {
                old.app.window.destroy();
            }
        }
        self.windows = prepared;
        self.catalogs.clear();
        for window in &self.windows {
            self.catalogs.extend(window.app.update_barriers());
        }
        Ok(())
    }
    pub(super) fn ready(&self) -> bool {
        // An unreachable peer cannot settle; waiting for it would postpone every update until it
        // returns (a dead master timed out each GUI replacement). The candidate keeps retrying it.
        barriers_complete(&self.catalogs)
            && self.windows.iter().all(|window| window.app.primary.quiet())
    }
    pub(super) fn arrange(&self) {
        for window in &self.windows {
            // The warmed window may be reused. Apply the split once, from the frozen snapshot.
            window.apply_desktop();
            if let Err(error) = window.app.arrange(&window.arrangement) {
                eprintln!("worminal: window split not restored: {error}");
            }
        }
        self.select();
        for window in &self.windows {
            window.app.restore_sidebar(&window.sidebar, Some);
        }
    }
    pub(super) fn select(&self) {
        for window in &self.windows {
            // A shell may exit independently while committing. Use the daemon's existing
            // fallback rather than rejecting the GUI transaction or resurrecting that shell.
            if window
                .app
                .pages
                .borrow()
                .iter()
                .any(|page| page.id == window.view.selected)
            {
                window.app.select_id(window.view.selected);
            }
        }
    }
    pub(super) fn finish(&mut self, bytes: &[u8]) -> io::Result<()> {
        if !bytes.is_empty() {
            let views = gui_handoff::decode_presentations(bytes)?;
            if views.len() != self.windows.len() {
                return Err(io::Error::other("Invalid final window count"));
            }
            for view in views {
                let window = self
                    .windows
                    .iter_mut()
                    .find(|window| window.id == view.id)
                    .ok_or_else(|| io::Error::other("Invalid final window identity"))?;
                apply(&window.app, view);
                window.view = view;
            }
        }
        self.select();
        for window in &mut self.windows {
            window.apply_desktop();
            for selection in window.selections.drain(..) {
                if let Some(terminal) = window.app.terminal(selection.tab) {
                    terminal.carry_selection(selection)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn focus(&self) -> Option<u32> {
        self.windows
            .iter()
            .find(|window| window.view.flags & 4 != 0)
            .map(|window| window.app.state_id)
    }
    pub(super) fn closing(&self, id: u32) -> bool {
        self.windows.iter().any(|window| {
            window.app.state_id == id
                && (window.view.flags & gui_handoff::CLOSE_REQUESTED != 0
                    || window.app.close_after_update.get())
        })
    }
    pub(super) fn close_requested(&self) {
        for window in &self.windows {
            if window.view.flags & gui_handoff::CLOSE_REQUESTED != 0
                || window.app.close_after_update.replace(false)
            {
                window.app.window.close();
            }
        }
    }
}
fn open(state: &Window, candidate: bool) -> io::Result<Rc<App>> {
    let mut config = Config::parse(&state.request, candidate)?;
    config.attach = true;
    config.command.clear();
    config.browser_url = None;
    config.zoom = state.zoom;
    // Windows of earlier versions held their own master links: the window's own (`--master`) and those in
    // `links`. Hand those masters to the daemon, which owns master links now, without prompting.
    let mut masters: Vec<_> = config.master.take().into_iter().collect();
    for link in &state.links {
        if let Some(master) = Config::parse(&link.request, candidate)?.master {
            masters.push(master);
        }
    }
    let app = App::open_mode(config, true)?;
    for master in masters {
        app.send(
            0,
            worminal_protocol::worp::commands::CommandKind::Master {
                operation: worminal_protocol::worp::commands::MasterOperation::AttachQuietly,
                host: master.into_encoded_bytes(),
                launch: None,
            },
        );
    }
    Ok(app)
}
fn apply(app: &Rc<App>, view: gui_handoff::Presentation) {
    if app.fonts.borrow().zoom() != view.zoom {
        app.set_zoom(view.zoom);
    }
    app.geometry_pending.set(false);
    app.window
        .set_default_size(view.geometry[2], view.geometry[3]);
    app.window.resize(view.geometry[2], view.geometry[3]);
    if crate::graphics_ffi::x11(&app.window) {
        app.window.move_(view.geometry[0], view.geometry[1]);
    }
    if view.flags & 1 != 0 {
        app.window.maximize();
    } else {
        app.window.unmaximize();
    }
    if view.flags & 2 != 0 {
        app.window.fullscreen();
    } else {
        app.window.unfullscreen();
    }
}
