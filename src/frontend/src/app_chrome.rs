//! Application chrome shares terminal metrics, while labels keep filesystem bytes out of display text handling.
use super::{notifications, App};
use crate::tabs::{Slot, Tab};
use gtk::{gio, prelude::*};
use std::rc::Rc;
use worminal_protocol::{worp::commands::CommandKind, ATTENTION_DONE};
use worminal_workspace::{browser_target::split_ssh_proxy, WORKSPACE_BROWSER_HOME};

fn browser_label(url: &str, title: &str) -> String {
    if let Ok(uri) = glib::Uri::parse(url, glib::UriFlags::ENCODED) {
        if uri.scheme().eq_ignore_ascii_case("file") {
            let document =
                uri.to_string_partial(glib::UriHideFlags::QUERY | glib::UriHideFlags::FRAGMENT);
            if let Some(name) = gio::File::for_uri(&document).basename() {
                return name.to_string_lossy().into_owned();
            }
        }
    }
    title.to_string()
}
impl App {
    /// A tab's notification: shown on the desktop, or answered for the program when it asked for a reply.
    pub(super) fn notify(self: &Rc<Self>, tab: u32, bytes: &[u8]) {
        let outcome = self.notifications.borrow_mut().receive(tab, bytes);
        match outcome {
            Some(notifications::Outcome::Show(message)) => {
                self.alert(tab, ATTENTION_DONE);
                let focused =
                    self.active.get() == tab && self.window.is_active() && !self.sidebar_focused();
                let visible = self.is_visible(tab)
                    && self.window.is_mapped()
                    && self.window.window().is_some_and(|window| {
                        !window.state().contains(gtk::gdk::WindowState::ICONIFIED)
                    });
                if !message.should_show(focused, visible) {
                    return;
                }
                let weak = Rc::downgrade(self);
                self.notification_desktop
                    .show(Some(tab), message, move |token| {
                        if let Some(app) = weak.upgrade() {
                            if app.closing.get()
                                || app.replacing.get()
                                || !app.pages.borrow().iter().any(|page| page.id == tab)
                            {
                                return;
                            }
                            app.select_id(tab);
                            if let Some(token) = token {
                                app.window.set_startup_id(&token);
                            }
                            crate::graphics_ffi::show_window(&app.window);
                        }
                    });
            }
            Some(notifications::Outcome::Reply(bytes)) => self.send(
                tab,
                CommandKind::Input {
                    bytes,
                    control: worminal_protocol::worp::commands::Control::Preserve,
                },
            ),
            None => {}
        }
    }
    /// Size a new window so its terminal shows the configured columns and rows, once they are measurable.
    pub(super) fn fit_geometry(&self, terminal: &crate::terminal::Terminal) {
        // The fit adds the chrome around the terminal (window size less the terminal's allocation), so an
        // unallocated terminal would count the whole window as chrome and nearly double it. Its first real
        // allocation reports `Resized` and fits then.
        if !self.geometry_pending.get()
            || !self.window.is_mapped()
            || terminal.widget().allocated_width() <= 1
        {
            return;
        }
        if let Some(metrics) = terminal.metrics() {
            self.geometry_pending.set(false);
            let (width, height) = self.window.size();
            self.window.resize(
                self.config.columns as i32 * metrics.width + width
                    - terminal.widget().allocated_width()
                    + 4,
                self.config.rows as i32 * metrics.height + height
                    - terminal.widget().allocated_height()
                    + 4,
            );
        }
    }
    pub(super) fn trace_selection(&self) {
        use gtk::gdk;
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !ENABLED.get_or_init(|| std::env::var_os("WORMINAL_TEST_SELECTION").is_some()) {
            return;
        }
        let Some(window) = self.window.window() else {
            return;
        };
        let pages = self.pages.borrow();
        let Some(page) = pages.iter().find(|page| page.id == self.active.get()) else {
            return;
        };
        let cursor = page
            .terminal
            .as_ref()
            .map_or(0, crate::terminal::Terminal::cursor_style);
        let selection = format!("{cursor} {}", page.title);
        gdk::property_change(
            &window,
            &gdk::Atom::intern("_WORMINAL_TEST_SELECTION"),
            &gdk::Atom::intern("UTF8_STRING"),
            8,
            gdk::PropMode::Replace,
            gdk::ChangeData::UChars(selection.as_bytes()),
        );
    }

    pub(super) fn refresh_tabs(&self) {
        if self.syncing.get() {
            return;
        }
        self.trace_selection();
        self.reorder_panes();
        let pages = self.pages.borrow();
        let mut entries: Vec<_> = pages
            .iter()
            .map(|page| {
                let proxy = page.browser.then(|| split_ssh_proxy(&page.url)).flatten();
                let shortcuts = self.shortcuts.borrow();
                let shortcut = shortcuts.get(&page.id);
                let label = if let Some(shortcut) = shortcut {
                    shortcut.name.clone()
                } else if let Some((endpoint, url)) = proxy {
                    if url == WORKSPACE_BROWSER_HOME || page.title.is_empty() {
                        endpoint.to_owned()
                    } else {
                        browser_label(url, &page.title)
                    }
                } else if page.browser {
                    browser_label(&page.url, &page.title)
                } else {
                    use std::os::unix::ffi::OsStrExt;
                    worminal_workspace::tab_view::terminal_label(
                        page.directory.as_os_str().as_bytes(),
                        page.ssh_user.as_deref().map(str::as_bytes),
                    )
                };
                page.label.set_text(&label);
                let (starrable, starred) = self.bookmark_state(page.id);
                Tab {
                    id: page.id,
                    label,
                    browser: page.browser,
                    proxy: proxy.is_some(),
                    shortcut: shortcut.is_some(),
                    remote: self.master_of(page.id).is_some(),
                    ssh: page.ssh_user.is_some(),
                    busy: page.busy,
                    background_job: page.background_job,
                    starrable,
                    starred,
                }
            })
            .collect();
        worminal_workspace::tab_view::pins_first(&mut entries, |tab| tab.starred);
        for pane in self.panes() {
            let members = self.tabs_of(&pane);
            let active = self.active_of(&pane).unwrap_or(0);
            let palette = pages
                .iter()
                .find(|page| page.id == active)
                .map(|page| page.palette.clone());
            let own = entries
                .iter()
                .filter(|entry| members.contains(&entry.id))
                .cloned()
                .collect();
            pane.strip.update(own, active, palette);
        }
        drop(pages);
        for pane in self.panes() {
            self.show_sidebar(&pane);
        }
    }
    pub(super) fn select_index(self: &Rc<Self>, index: u32) {
        let notebook = self.notebook();
        let widget = notebook.nth_page(Some(index));
        let id = self
            .pages
            .borrow()
            .iter()
            .find(|page| Some(&page.widget) == widget.as_ref())
            .map(|page| page.id);
        if let Some(id) = id {
            self.select_id(id);
        }
    }
    /// The daemon owns tab order. Ask it to put `id` in `slot`; the catalog it publishes reorders the strip.
    pub(super) fn move_tab(self: &Rc<Self>, id: u32, slot: Slot) {
        let index = |id| self.pages.borrow().iter().position(|page| page.id == id);
        // The daemon's position is the tab's index once moved, so a tab from before the slot leaves a gap there.
        if let (Some(from), Some(to)) = (index(id), index(slot.tab)) {
            let position = worminal_workspace::tab_controls::move_position(from, to, slot.after);
            self.send(id, CommandKind::Move { position });
        }
    }
    pub(super) fn select_id(self: &Rc<Self>, id: u32) {
        let Some(pane) = self.pane_of(id) else { return };
        let index = self
            .page_widget(id)
            .and_then(|widget| pane.notebook.page_num(&widget));
        self.focus_pane(&pane);
        if pane.notebook.current_page() == index {
            self.activate(id);
        } else {
            pane.notebook.set_current_page(index);
        }
    }
}
pub(super) fn outline(window: &gtk::Window, content: &impl IsA<gtk::Widget>) {
    let overlay = gtk::Overlay::new();
    overlay.add(content);
    // Decorative widgets intercept GTK drag hit testing even with pointer pass-through.
    // Painting after the container's children keeps file drops aimed at terminal content.
    overlay.connect_local("draw", true, glib::clone!(@weak window => @default-return None, move |values| {
        let widget = values[0].get::<gtk::Overlay>().unwrap();
        let cr = values[1].get::<cairo::Context>().unwrap();
        let shade = if window.is_active() { 0.6 } else { 0.3 };
        cr.set_source_rgb(shade, shade, shade); cr.set_line_width(1.0);
        cr.rectangle(0.5, 0.5, f64::from(widget.allocated_width() - 1), f64::from(widget.allocated_height() - 1));
        if let Err(error) = cr.stroke() { eprintln!("worminal: outline: {error}"); }
        Some(false.to_value())
    }));
    window.connect_is_active_notify(glib::clone!(@weak overlay as border => move |_| {
        let width = border.allocated_width(); let height = border.allocated_height();
        let edges = [(0, 0, width, 1), (0, height - 1, width, 1),
            (0, 0, 1, height), (width - 1, 0, 1, height)];
        for (x, y, w, h) in edges {
            border.queue_draw_area(x, y, w, h);
        }
    }));
    window.add(&overlay);
}

#[cfg(test)]
mod tests {
    use super::browser_label;
    #[test]
    fn file_labels_decode_the_path_without_query_or_fragment() {
        assert_eq!(
            browser_label(
                "file:///a/literal%20%2B%23%3F%25%20%C3%BC.html?route=x#anchor",
                "Page title"
            ),
            "literal +#?% ü.html"
        );
        assert_eq!(
            browser_label("https://example.invalid/a.html?route=x", "Document title"),
            "Document title"
        );
    }
}
