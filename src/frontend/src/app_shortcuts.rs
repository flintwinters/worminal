use super::App;
use crate::layout::Direction;
use gtk::{
    gdk::{self, keys::constants as key, ModifierType as Mod},
    prelude::*,
};
use std::rc::Rc;
use worminal_protocol::worp::commands::CommandKind;
use worminal_protocol::WIRE_FEATURE_SELECT_ALL;
use worminal_workspace::tab_controls::{self, Action, Position};

impl App {
    #[expect(clippy::too_many_lines, reason = "one arm per keyboard shortcut")]
    pub(super) fn shortcut(self: &Rc<Self>, event: &gdk::EventKey) -> bool {
        if self.replacing.get() {
            return true;
        }
        // Windows map before their initial catalog arrives. Preserve early keystrokes until a widget exists.
        if self.active.get() == 0
            && (self.primary.initial_claim.get()
                || self.primary.pending_tabs.get() != 0
                || self.primary.requested.get() != 0)
        {
            let mut early = self.early_keys.borrow_mut();
            if early.len() < 256 {
                early.push_back(event.clone());
            }
            return true;
        }
        let value = event.keyval().to_lower();
        let modifiers = event.state() & (Mod::CONTROL_MASK | Mod::SHIFT_MASK | Mod::MOD1_MASK);
        if modifiers == Mod::CONTROL_MASK && value == key::h {
            self.toggle_history();
            return true;
        }
        // The panel's own keys (Escape, arrows, Enter) must reach it, not the page behind it.
        if let Some(browser) = self
            .browser(self.active.get())
            .filter(|_| !self.sidebar_focused())
        {
            if browser.shortcut(event) {
                return true;
            }
        }
        let state = event.state() & (Mod::CONTROL_MASK | Mod::SHIFT_MASK | Mod::MOD1_MASK);
        // F11 is the desktop convention; Ctrl+Shift+F serves window frames that offer no fullscreen control
        // (WSLg) and keyboards without F11.
        if (state.is_empty() && value == key::F11)
            || (state == Mod::CONTROL_MASK | Mod::SHIFT_MASK && value == key::f)
        {
            let fullscreen = self
                .window
                .window()
                .is_some_and(|window| window.state().contains(gdk::WindowState::FULLSCREEN));
            if fullscreen {
                self.window.unfullscreen();
            } else {
                self.window.fullscreen();
            }
            return true;
        }
        let control_shift = Mod::CONTROL_MASK | Mod::SHIFT_MASK;
        let browser = self
            .pages
            .borrow()
            .iter()
            .any(|page| page.id == self.active.get() && page.browser);
        if state == control_shift && value == key::a {
            if let Some(terminal) = self.terminal(self.active.get()) {
                if self.features() & WIRE_FEATURE_SELECT_ALL == 0 {
                    self.message(Some("Select all requires an updated workspace service."));
                } else {
                    terminal.select_all();
                }
                return true;
            }
        }
        let tab_key = if [key::Tab, key::ISO_Left_Tab].contains(&value) {
            Some('\t')
        } else {
            value.to_unicode()
        };
        if self.sidebar_focused()
            && tab_key == Some('\t')
            && (state == Mod::CONTROL_MASK || state == control_shift)
        {
            self.cycle_sidebar(state == control_shift);
            return true;
        }
        if let Some(action) = tab_key.and_then(|key| tab_controls::shortcut(key, state.bits())) {
            match action {
                Action::New if browser => {
                    self.open_browser(worminal_workspace::WORKSPACE_BROWSER_HOME)
                }
                Action::New => self.new_tab(),
                Action::Close => {
                    self.send(self.active.get(), CommandKind::Close { receipt: false })
                }
                Action::Bookmark => self.toggle_bookmark(self.active.get()),
                Action::Select(position) if self.sidebar_focused() => self.select_sidebar(position),
                Action::Select(position) => self.select_position(position),
                Action::Cycle {
                    previous,
                    tinted_only,
                } => self.cycle_tab(previous, tinted_only),
            }
            return true;
        }
        if state == Mod::CONTROL_MASK && browser && [key::d, key::q].contains(&value) {
            let closing = self.active.get();
            if value == key::q {
                self.new_tab();
            }
            self.send(closing, CommandKind::Close { receipt: false });
            return true;
        }
        // Alt+arrow, Ctrl+Alt+arrow or Ctrl+Shift+arrow focuses the pane that way; Alt+Shift+arrow moves the tab there like
        // a drag would. Each leaves the keystroke to the application when it has nothing to do (no split, nothing
        // to move). Window managers often claim Ctrl+Alt+arrow for workspaces, so Alt and Ctrl+Shift remain.
        // Ctrl+Shift+Alt+arrow is not used: GNOME owns it and some keyboards cannot send it.
        let move_tab = state == Mod::MOD1_MASK | Mod::SHIFT_MASK;
        let focus_pane = state == control_shift
            || state == Mod::MOD1_MASK
            || state == Mod::CONTROL_MASK | Mod::MOD1_MASK;
        if focus_pane || move_tab {
            let direction = match value {
                key::Left => Some(Direction::Left),
                key::Right => Some(Direction::Right),
                key::Up => Some(Direction::Up),
                key::Down => Some(Direction::Down),
                _ => None,
            };
            if let Some(direction) = direction {
                return if move_tab {
                    self.move_toward(direction)
                } else if self.sidebar_focused() {
                    if direction == Direction::Right {
                        if let Some(terminal) = self.terminal(self.active.get()) {
                            terminal.widget().grab_focus();
                        } else {
                            self.claim_browser(self.active.get());
                        }
                        self.sidebar_focus_changed();
                        true
                    } else {
                        false
                    }
                } else if self.focus_toward(direction) {
                    true
                } else if direction == Direction::Left && self.focus_sidebar() {
                    self.sidebar_focus_changed();
                    true
                } else {
                    false
                };
            }
        }
        let mut zoom = self.fonts.borrow().zoom();
        if state == control_shift {
            // While the panel is asking for a host, paste goes to its prompt.
            if value == key::v && self.panel.paste() {
                return true;
            }
            match value {
                key::t => {
                    self.new_tab();
                    return true;
                }
                key::n => {
                    let mut config = self.config.clone();
                    config.command.clear();
                    config.attach = false;
                    config.title = if config.candidate {
                        "Worminal Rust"
                    } else {
                        "Worminal"
                    }
                    .into();
                    config.output.clear();
                    config.line.clear();
                    config.browser_url = None;
                    config.zoom = self.fonts.borrow().zoom();
                    if let Err(error) = Self::launch(config) {
                        self.message(Some(&error.to_string()));
                    }
                    return true;
                }
                key::w => {
                    self.send(self.active.get(), CommandKind::Close { receipt: false });
                    return true;
                }
                key::x => {
                    self.unsplit();
                    return true;
                }
                // Close the window and forget its layout, so the next start is fresh.
                key::q => {
                    self.close_without_layout();
                    return true;
                }
                // B for bookmarks; P also works for keyboards that can send it (a membrane keyboard may not).
                key::b | key::p => {
                    self.toggle_panel();
                    return true;
                }
                key::c | key::v | key::y => {
                    if let Some(terminal) = self.terminal(self.active.get()) {
                        if value == key::c {
                            terminal.copy(gdk::SELECTION_CLIPBOARD);
                        } else {
                            terminal.paste(if value == key::y {
                                gdk::SELECTION_PRIMARY
                            } else {
                                gdk::SELECTION_CLIPBOARD
                            });
                        }
                    } else {
                        return false;
                    }
                    return true;
                }
                key::Home => zoom = 0.0,
                key::Page_Up | key::plus => zoom += 1.0,
                key::Page_Down => zoom -= 1.0,
                _ => return false,
            }
        } else if state == Mod::CONTROL_MASK && [key::equal, key::minus].contains(&value) {
            zoom += if value == key::equal { 1.0 } else { -1.0 };
        } else if state == Mod::CONTROL_MASK || state == Mod::MOD1_MASK {
            if let Some(position) = value.to_unicode().and_then(Position::digit) {
                self.select_position(position);
                return true;
            }
            return false;
        } else {
            return false;
        }
        self.set_zoom(zoom);
        true
    }

    fn select_position(self: &Rc<Self>, position: Position) {
        if let Some(index) = position.resolve(self.notebook().n_pages() as usize) {
            self.select_index(index as u32);
        }
    }

    /// Zoom every window of this process and save the resulting size as `font.size`, so the next window or
    /// process starts there too. Pango clamps below 4pt (`Font::resolve`), and so does the saved size.
    pub(super) fn set_zoom(self: &Rc<Self>, zoom: f64) {
        // Every page must receive the same bounded zoom, including browser views.
        let zoom = zoom.clamp(-10.0, 40.0);
        for app in super::upgrade::windows() {
            app.apply_zoom(zoom);
        }
        // Key repeat changes the zoom many times a second; write once it settles.
        static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let generation = GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let app = self.clone();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
            if GENERATION.load(std::sync::atomic::Ordering::Relaxed) != generation {
                return;
            }
            let size = (worminal_config::get().font_size + zoom).max(4.0);
            match worminal_config::sync::set_key(&["font", "size"], size.into()) {
                Ok(()) => crate::fonts::set_saved_zoom(zoom),
                Err(error) => app.message(Some(&format!("Could not save the font size: {error}"))),
            }
        });
    }

    fn apply_zoom(self: &Rc<Self>, zoom: f64) {
        self.fonts.borrow_mut().set_zoom(zoom);
        let terminals: Vec<_> = self
            .pages
            .borrow()
            .iter()
            .filter_map(|page| page.terminal.clone())
            .collect();
        for terminal in terminals {
            terminal.zoom();
        }
        for page in self.pages.borrow().iter() {
            if let Some(browser) = page.view.borrow().as_ref() {
                browser.zoom(zoom);
            }
        }
        self.refresh_tabs();
    }

    /// Select the next (or previous) tab; `tinted_only` skips tabs without a background fill in their strip.
    pub(super) fn cycle_tab(self: &Rc<Self>, previous: bool, tinted_only: bool) {
        let count = self.notebook().n_pages();
        let current = self.notebook().current_page().unwrap_or(0);
        let target = tab_controls::cycle(current as usize, count as usize, previous, |index| {
            !tinted_only || {
                let widget = self.notebook().nth_page(Some(index as u32));
                let id = self
                    .pages
                    .borrow()
                    .iter()
                    .find(|page| Some(&page.widget) == widget.as_ref())
                    .map(|page| page.id);
                id.is_some_and(|id| self.panes().iter().any(|pane| pane.strip.tinted(id)))
            }
        });
        if let Some(index) = target {
            self.select_index(index as u32);
        }
    }
}
