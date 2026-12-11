//! A resizable sidebar beside a content view, using the same GTK divider as pane splits.
use gtk::prelude::*;
use std::{cell::Cell, rc::Rc};

/// Default width for every sidebar, in terminal cells.
pub const DEFAULT_CELLS: i32 = 40;

pub struct Sidebar {
    paned: gtk::Paned,
    slot: gtk::Box,
    width: Cell<Option<i32>>,
    suppressed: Rc<Cell<bool>>,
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
            suppressed: Rc::new(Cell::new(false)),
        }
    }

    pub fn widget(&self) -> &gtk::Paned {
        &self.paned
    }

    /// Temporarily hide a pane sidebar while the window-wide panel replaces it.
    pub fn set_suppressed(&self, suppressed: bool) {
        if self.suppressed.replace(suppressed) == suppressed {
            return;
        }
        if suppressed {
            if self.slot.is_visible() {
                let width = self.paned.position();
                if width > 0 {
                    self.width.set(Some(width));
                }
                self.slot.hide();
            }
        } else if !self.slot.children().is_empty() {
            self.slot.show();
            self.place();
        }
    }

    fn place(&self) {
        let Some(width) = self.width.get() else {
            return;
        };
        let weak = self.paned.downgrade();
        let suppressed = self.suppressed.clone();
        glib::idle_add_local_once(move || {
            if !suppressed.get() {
                if let Some(paned) = weak.upgrade() {
                    paned.set_position(width);
                }
            }
        });
    }

    pub fn show(&self, child: &impl IsA<gtk::Widget>, width: i32) {
        self.slot.pack_start(child, true, true, 0);
        if self.width.get().is_none() {
            self.width.set(Some(width));
        }
        if !self.suppressed.get() {
            self.slot.show();
        }
        child.show();
        if !self.suppressed.get() {
            // As with pane splits, place the divider after GTK allocates its children.
            self.place();
        }
    }

    pub fn hide(&self, child: &impl IsA<gtk::Widget>) {
        if self.slot.is_visible() {
            let width = self.paned.position();
            if width > 0 {
                self.width.set(Some(width));
            }
        }
        self.slot.remove(child);
        self.slot.hide();
    }
}
