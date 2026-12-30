//! The window sidebar's shared tab strip, list actions, focus and active file view.
use super::{bookmarks::store, App};
use crate::panel::{BookmarksTab, Callbacks, PanelAction, PanelTabs};
use crate::panel_tabs::HistoryTab;
use gtk::prelude::*;
use std::rc::Rc;
use worminal_protocol::worp::events::FileList;
use worminal_workspace::sidebar_state::{Sidebar, PANEL_COUNT};

impl App {
    pub(super) fn initialize_file_sidebar(self: &Rc<Self>) {
        self.sidebar.follow_layout(Rc::new(
            glib::clone!(@weak self as app => move || app.layout_changed()),
        ));
        let files = crate::file_sidebar::FileSidebar::new(Rc::new(
            glib::clone!(@weak self as app => move |action| app.open_entry(app.focused_pane().id, action)),
        ));
        if worminal_config::get().file_sidebar {
            files.reserve(&self.sidebar, &self.fonts, &Default::default());
        }
        assert!(self.files.set(files).is_ok());
        self.sidebar.tabs().connect(crate::tabs::Actions {
            select: Box::new(glib::clone!(@weak self as app => move |id| app.select_sidebar_view(id as usize - 1))),
            close: Box::new(|_| {}),
            moved: Box::new(|_, _| {}),
            locate: Box::new(|_, _, _| None),
            hover: Box::new(|_| {}),
            land: Box::new(|_, _| {}),
            ghost: Box::new(|_| {}),
            star: Box::new(|_| {}),
        });

        self.window.connect_set_focus(glib::clone!(@weak self as app => move |_, _| {
            glib::idle_add_local_once(glib::clone!(@weak app => move || app.sidebar_focus_changed()));
        }));
    }
    /// Ctrl+Shift+B (or P): open the panel; if it is open but the keyboard is elsewhere, move the keyboard to it;
    /// if it already has the keyboard, close it.
    pub(super) fn toggle_panel(self: &Rc<Self>) {
        if !self.panel.is_open() {
            self.open_panel();
        } else if self.panel.selected() != Some(0) {
            self.select_sidebar_view(1);
        } else if self.panel.has_focus() {
            self.close_panel();
        } else {
            self.panel.focus();
        }
    }
    pub(super) fn toggle_history(self: &Rc<Self>) {
        if self.panel.is_open() && self.panel.selected() == Some(1) && self.panel.has_focus() {
            self.close_panel();
            return;
        }
        if !self.panel.is_open() {
            self.open_panel();
        }
        self.refresh_panel();
        self.select_sidebar_view(2);
    }
    pub(super) fn open_panel(self: &Rc<Self>) {
        // Another window may have changed the list since this one last looked.
        self.reload_bookmarks();
        let palette = {
            let pages = self.pages.borrow();
            pages
                .iter()
                .find(|page| page.id == self.active.get())
                .or_else(|| pages.first())
                .map(|page| page.palette.clone())
        };
        let Some(palette) = palette else { return };
        self.panel.open(
            &self.sidebar,
            self.fonts.clone(),
            palette,
            self.panel_tabs(),
            Callbacks {
                act: Box::new(
                    glib::clone!(@weak self as app => move |action| app.panel_action(action)),
                ),
                close: Box::new(glib::clone!(@weak self as app => move || app.close_panel())),
                cycle: Box::new(
                    glib::clone!(@weak self as app => move |previous| app.cycle_sidebar(previous)),
                ),
            },
        );
    }
    pub(super) fn sidebar_focused(&self) -> bool {
        self.panel.has_focus() || self.files.get().is_some_and(|files| files.has_focus())
    }
    pub(super) fn focus_sidebar(&self) -> bool {
        if self.panel.is_open() {
            self.panel.focus();
            return true;
        }
        if let Some(files) = self.files.get().filter(|files| files.available()) {
            files.focus();
            return true;
        }
        false
    }
    fn select_sidebar_view(self: &Rc<Self>, index: usize) {
        if index == 0 {
            self.panel.close(&self.sidebar);
            if let Some(files) = self.files.get() {
                files.focus();
            }
        } else {
            if !self.panel.is_open() {
                self.open_panel();
            }
            self.panel.select(index - 1);
        }
        self.sidebar_focus_changed();
        self.layout_changed();
    }
    /// The same tab keys operate on the sidebar while it has focus.
    pub(super) fn select_sidebar(
        self: &Rc<Self>,
        position: worminal_workspace::tab_controls::Position,
    ) {
        let first = usize::from(!self.files.get().is_some_and(|files| files.available()));
        if let Some(index) = position.resolve(1 + PANEL_COUNT - first) {
            self.select_sidebar_view(first + index);
        }
    }
    pub(super) fn cycle_sidebar(self: &Rc<Self>, previous: bool) {
        let first = usize::from(!self.files.get().is_some_and(|files| files.available()));
        let current = self.panel.selected().map_or(0, |index| index + 1);
        let count = 1 + PANEL_COUNT - first;
        let next = first + (current - first + if previous { count - 1 } else { 1 }) % count;
        self.select_sidebar_view(next);
    }
    pub(super) fn sidebar_focus_changed(&self) {
        let in_sidebar = self.sidebar_focused();
        let focused = self.focused_pane().id;
        let mut entries = Vec::new();
        if self.files.get().is_some_and(|files| files.available()) {
            entries.push(crate::tabs::Tab {
                id: 1,
                label: "Files".into(),
                ..Default::default()
            });
        }
        entries.extend(
            [(2, "Pins"), (3, "History")]
                .into_iter()
                .map(|(id, label)| crate::tabs::Tab {
                    id,
                    label: label.into(),
                    ..Default::default()
                }),
        );
        let selected = self.panel.selected().map_or(1, |index| index as u32 + 2);
        let palette = self
            .pages
            .borrow()
            .iter()
            .find(|page| page.id == self.active.get())
            .map(|page| page.palette.clone());
        self.sidebar.tabs().update(entries, selected, palette);
        if self.sidebar.tabs().focus(in_sidebar) {
            self.sidebar.widget().queue_draw();
            self.panes.widget().queue_draw();
        }
        for pane in self.panes() {
            pane.strip.focus(!in_sidebar && pane.id == focused);
        }
    }
    /// Free the panel and give the keyboard back to the tab being viewed.
    pub(super) fn close_panel(self: &Rc<Self>) {
        self.panel.close(&self.sidebar);
        match self.terminal(self.active.get()) {
            Some(terminal) => terminal.widget().grab_focus(),
            None if self.active.get() != 0 => self.claim_browser(self.active.get()),
            None => {}
        }
    }
    /// The panel's tabs, in order; Bookmarks first. New lists join here.
    fn panel_tabs(&self) -> PanelTabs {
        let home = std::env::var("HOME").ok();
        [
            Box::new(BookmarksTab::new(
                self.bookmarks.borrow().clone(),
                home.clone(),
            )),
            Box::new(HistoryTab::new(
                super::history_store().list().unwrap_or_default(),
                home,
            )),
        ]
    }
    pub(super) fn refresh_panel(&self) {
        if self.panel.is_open() {
            self.panel.set_tabs(self.panel_tabs());
        }
    }
    pub(super) fn panel_action(self: &Rc<Self>, action: PanelAction) {
        match action {
            PanelAction::RemoveBookmark(target) => match store().remove(&target) {
                Ok(_) => self.reload_bookmarks(),
                Err(error) => self.message(Some(&error.to_string())),
            },
            // The new tab takes the keyboard when it arrives, so the panel only has to get out of the way.
            PanelAction::OpenTerminal { directory, master } => {
                self.close_panel();
                self.open_bookmarked_terminal(directory, master);
            }
            PanelAction::AddBookmark(bookmark) => match store().add(bookmark) {
                Ok(_) => self.reload_bookmarks(),
                Err(error) => self.message(Some(&error.to_string())),
            },
            PanelAction::RenameBookmark { target, title } => match store().rename(&target, title) {
                Ok(_) => self.reload_bookmarks(),
                Err(error) => self.message(Some(&error.to_string())),
            },
            PanelAction::OpenHost(endpoint, port) => {
                self.close_panel();
                self.open_bookmarked_host(endpoint, port);
            }
            PanelAction::OpenUrl(url) => {
                self.close_panel();
                self.open_browser(&url);
            }
        }
    }
    pub(super) fn sidebar_snapshot(&self, key: impl Fn(u32) -> Option<u32>) -> Sidebar {
        let pages = self.pages.borrow();
        let files = pages
            .iter()
            .filter_map(|page| {
                let scroll = &page.files.scroll;
                if scroll.top.get() == 0 && scroll.command_top.get() == 0 {
                    return None;
                }
                Some((key(page.id)?, scroll.as_ref().clone()))
            })
            .collect();
        Sidebar {
            files,
            panels: self.panel.cursors(),
            selected: self.panel.selected(),
            width: self.sidebar.width(),
        }
    }

    pub(super) fn restore_sidebar(
        self: &Rc<Self>,
        saved: &Sidebar,
        key: impl Fn(u32) -> Option<u32>,
    ) {
        for page in self.pages.borrow_mut().iter_mut() {
            let Some(scroll) = key(page.id).and_then(|key| saved.files.get(&key)) else {
                continue;
            };
            if page
                .files
                .list
                .as_ref()
                .is_none_or(|list| list.directory == scroll.directory)
            {
                page.files.scroll = Rc::new(scroll.clone());
            }
        }
        self.sidebar.restore_width(saved.width);
        self.panel.restore_cursors(saved.panels);
        self.show_sidebar(&self.focused_pane());
        if let Some(index) = saved.selected.filter(|index| *index < saved.panels.len()) {
            self.select_sidebar_view(index + 1);
        }
    }

    /// A tab's directory listing from its daemon, shown when its pane is active.
    pub(super) fn show_files(&self, tab: u32, list: &FileList) {
        let mut pages = self.pages.borrow_mut();
        let Some(page) = pages
            .iter_mut()
            .find(|page| page.id == tab && page.terminal.is_some())
        else {
            return;
        };
        page.files.update(list);
        drop(pages);
        if let Some(pane) = self.pane_of(tab) {
            self.show_sidebar(&pane);
        }
    }
}
