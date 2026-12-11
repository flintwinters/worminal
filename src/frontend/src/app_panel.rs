//! The side panel's window glue: opening and closing it, the lists it shows and what its actions do; and each
//! the file view, which shows the active tab's listing from its daemon.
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
    }
    fn open_panel(self: &Rc<Self>) {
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
            },
        );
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
