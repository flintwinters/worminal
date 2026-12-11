//! A resizable sidebar beside a content view, using the same GTK divider as pane splits.
use gtk::prelude::*;
use std::cell::Cell;

pub struct Sidebar {
    paned: gtk::Paned,
    slot: gtk::Box,
    width: Cell<Option<i32>>,
}

impl Sidebar {
    pub fn new(content: &impl IsA<gtk::Widget>) -> Self {
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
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

    pub fn show(&self, child: &impl IsA<gtk::Widget>, width: i32) {
        self.slot.pack_start(child, true, true, 0);
        self.slot.show();
        child.show();
        // As with pane splits, place the divider after GTK has allocated its children.
        let width = self.width.get().unwrap_or(width);
        let weak = self.paned.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(paned) = weak.upgrade() {
                paned.set_position(width);
            }
        });
    }

    pub fn hide(&self, child: &impl IsA<gtk::Widget>) {
        self.width.set(Some(self.paned.position()));
        self.slot.remove(child);
        self.slot.hide();
    }
}
