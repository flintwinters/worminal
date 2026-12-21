//! The window sidebar's shared tab strip, list actions, focus and active file view.
use super::{bookmarks::store, App};
use crate::panel::{BookmarksTab, Callbacks, PanelAction, PanelTab};
use crate::panel_tabs::HistoryTab;
use gtk::prelude::*;
use std::rc::Rc;
use worminal_protocol::worp::events::FileList;

impl App {
    pub(super) fn initialize_file_sidebar(self: &Rc<Self>) {
        let files = crate::file_sidebar::FileSidebar::new(Rc::new(
            glib::clone!(@weak self as app => move |action| app.open_entry(app.focused_pane().id, action)),
        ));
        if worminal_config::get().file_sidebar {
            files.reserve(self.panel.sidebar(), &self.fonts, &Default::default());
        }
        assert!(self.files.set(files).is_ok());
        self.panel.sidebar().tabs().connect(crate::tabs::Actions {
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
            self.panel.select(0);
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
        self.panel.select(1);
        self.sidebar_focus_changed();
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
            self.panel.close();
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
    }
    /// The same tab keys operate on the sidebar while it has focus.
    pub(super) fn select_sidebar(
        self: &Rc<Self>,
        position: worminal_workspace::tab_controls::Position,
    ) {
        let first = usize::from(!self.files.get().is_some_and(|files| files.available()));
        if let Some(index) = position.resolve(3 - first) {
            self.select_sidebar_view(first + index);
        }
    }
    pub(super) fn cycle_sidebar(self: &Rc<Self>, previous: bool) {
        let first = usize::from(!self.files.get().is_some_and(|files| files.available()));
        let current = self.panel.selected().map_or(0, |index| index + 1);
        let count = 3 - first;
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
        self.panel
            .sidebar()
            .tabs()
            .update(entries, selected, palette);
        self.panel.sidebar().tabs().focus(in_sidebar);
        // The divider rule spans the whole column, so a focus change repaints it all, not just the strip.
        self.panel.sidebar().widget().queue_draw();
        // Only splits have pane outlines. Invalidating a single pane here also
        // invalidates the whole terminal on every catalog or file-list refresh.
        if self.panes.list.borrow().len() > 1 {
            self.panes.widget().queue_draw();
        }
        for pane in self.panes() {
            pane.strip.focus(!in_sidebar && pane.id == focused);
        }
    }
    /// Free the panel and give the keyboard back to the tab being viewed.
    pub(super) fn close_panel(self: &Rc<Self>) {
        self.panel.close();
        match self.terminal(self.active.get()) {
            Some(terminal) => terminal.widget().grab_focus(),
            None if self.active.get() != 0 => self.claim_browser(self.active.get()),
            None => {}
        }
    }
    /// The panel's tabs, in order; Bookmarks first. New lists join here.
    fn panel_tabs(&self) -> Vec<Box<dyn PanelTab>> {
        let home = std::env::var("HOME").ok();
        vec![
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
    /// A tab's directory listing from its daemon, shown when its pane is active.
    pub(super) fn show_files(&self, tab: u32, list: &FileList) {
        let mut pages = self.pages.borrow_mut();
        let Some(page) = pages
            .iter_mut()
            .find(|page| page.id == tab && page.terminal.is_some())
        else {
            return;
        };
        page.files = Some(Rc::new(list.clone()));
        drop(pages);
        if let Some(pane) = self.pane_of(tab) {
            self.show_sidebar(&pane);
        }
    }
}
