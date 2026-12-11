//! The window's single resizable sidebar, with interchangeable content views.
use gtk::prelude::*;
use std::cell::Cell;

/// The initial sidebar width in terminal cells.
pub const DEFAULT_CELLS: i32 = 40;

pub struct Sidebar {
    paned: gtk::Paned,
    slot: gtk::Stack,
    width: Cell<Option<i32>>,
}

impl Sidebar {
    pub fn new(content: &impl IsA<gtk::Widget>) -> Self {
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        let slot = gtk::Stack::new();
        slot.set_no_show_all(true);
        paned.pack1(&slot, false, true);
        paned.pack2(content, true, true);
        Self {
            paned,
            slot,
            width: Cell::new(None),
        }
    }

    pub fn widget(&self) -> &gtk::Paned {
        &self.paned
    }

    /// Register a view and optionally display it. Switching views keeps the same divider and width.
    pub fn show(&self, child: &impl IsA<gtk::Widget>, width: i32, select: bool) {
        if child.parent().is_none() {
            self.slot.add(child);
        }
        child.show();
        if !select {
            return;
        }
        let was_visible = self.slot.is_visible();
        self.slot.set_visible_child(child);
        self.slot.show();
        if !was_visible {
            let width = self.width.get().unwrap_or(width);
            self.width.set(Some(width));
            let weak = self.paned.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(paned) = weak.upgrade() {
                    paned.set_position(width);
                }
            });
        }
    }

    /// Remove a transient view; the stack returns to the remaining file view, if any.
    pub fn hide(&self, child: &impl IsA<gtk::Widget>) {
        if self.slot.children().len() == 1 {
            let width = self.paned.position();
            if width > 0 {
                self.width.set(Some(width));
            }
        }
        self.slot.remove(child);
        if self.slot.children().is_empty() {
            self.slot.hide();
        }
    }
}
