//! The window's single resizable sidebar, with interchangeable content views.
use crate::{fonts::Fonts, paint, tabs::Tabs};
use gtk::{gdk, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// The initial sidebar width in terminal cells.
pub const DEFAULT_CELLS: i32 = 20;

/// Lines one wheel notch scrolls in any sidebar view.
const WHEEL_LINES: f64 = 3.0;

/// The first line shown after scrolling `delta` lines from `top`, keeping the last page full.
pub fn scrolled(top: usize, delta: isize, count: usize, visible: usize) -> usize {
    top.saturating_add_signed(delta)
        .min(count.saturating_sub(visible.max(1)))
}

/// Whole lines a wheel event scrolls; `rest` carries the fraction a smooth scroll leaves over.
pub fn wheel_lines(event: &gdk::EventScroll, rest: &Cell<f64>) -> Option<isize> {
    let lines = match event.direction() {
        gdk::ScrollDirection::Up => -WHEEL_LINES,
        gdk::ScrollDirection::Down => WHEEL_LINES,
        gdk::ScrollDirection::Smooth => event.delta().1 * WHEEL_LINES,
        _ => return None,
    } + rest.get();
    let whole = lines.trunc();
    rest.set(lines - whole);
    Some(whole as isize)
}

pub fn list_widget() -> gtk::DrawingArea {
    let widget = gtk::DrawingArea::new();
    widget.set_can_focus(true);
    widget.add_events(
        gdk::EventMask::SCROLL_MASK
            | gdk::EventMask::SMOOTH_SCROLL_MASK
            | gdk::EventMask::BUTTON_PRESS_MASK,
    );
    widget
}

pub struct Sidebar {
    paned: gtk::Paned,
    slot: gtk::Stack,
    column: gtk::Box,
    tabs: Tabs,
    width: Cell<Option<i32>>,
}

impl Sidebar {
    pub fn new(content: &impl IsA<gtk::Widget>, fonts: Rc<RefCell<Fonts>>) -> Self {
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        let slot = gtk::Stack::new();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_no_show_all(true);
        let tabs = Tabs::new(fonts);
        column.pack_start(tabs.widget(), false, false, 0);
        column.pack_start(&slot, true, true, 0);
        // The column's edge is the sidebar's divider rule. Drawn here, over the strip and the view alike, it
        // spans the window's full height like the outline of a split pane.
        column.connect_local("draw", true, {
            let tabs = tabs.clone();
            move |values| {
                let column = values[0].get::<gtk::Box>().ok()?;
                let cr = values[1].get::<gtk::cairo::Context>().ok()?;
                if let Some(rule) = tabs.rule() {
                    paint::source(&cr, &rule);
                    cr.rectangle(
                        f64::from(column.allocated_width() - 1),
                        0.0,
                        1.0,
                        f64::from(column.allocated_height()),
                    );
                    if let Err(error) = cr.fill() {
                        eprintln!("worminal: sidebar rule: {error}");
                    }
                }
                Some(false.to_value())
            }
        });
        paned.pack1(&column, false, true);
        paned.pack2(content, true, true);
        Self {
            paned,
            slot,
            column,
            tabs,
            width: Cell::new(None),
        }
    }

    pub fn widget(&self) -> &gtk::Paned {
        &self.paned
    }

    pub fn width(&self) -> Option<i32> {
        if self.column.is_visible() && self.paned.position() > 0 {
            Some(self.paned.position())
        } else {
            self.width.get()
        }
    }

    pub fn restore_width(&self, width: Option<i32>) {
        if let Some(width) = width.filter(|width| *width > 0) {
            self.width.set(Some(width));
            self.paned.set_position(width);
        }
    }

    pub fn follow_layout(&self, changed: Rc<dyn Fn()>) {
        self.paned
            .connect_position_notify(glib::clone!(@strong changed => move |_| changed()));
        self.slot
            .connect_visible_child_notify(glib::clone!(@strong changed => move |_| changed()));
        self.slot.connect_add(move |_, child| {
            child.connect_event_after(glib::clone!(@strong changed => move |_, event| {
                if matches!(event.event_type(), gdk::EventType::Scroll | gdk::EventType::KeyPress | gdk::EventType::ButtonPress) {
                    changed();
                }
            }));
        });
    }

    pub fn tabs(&self) -> &Tabs {
        &self.tabs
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
        let was_visible = self.column.is_visible();
        self.slot.set_visible_child(child);
        self.tabs.widget().show();
        self.slot.show();
        self.column.show();
        if !was_visible {
            let width = self.width.get().unwrap_or(width);
            self.width.set(Some(width));
            self.paned.set_position(width);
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
            self.column.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::scrolled;

    #[test]
    fn scrolling_stays_within_the_list_and_keeps_the_last_page_full() {
        assert_eq!(scrolled(0, -3, 50, 10), 0);
        assert_eq!(scrolled(0, 3, 50, 10), 3);
        assert_eq!(scrolled(38, 3, 50, 10), 40);
        assert_eq!(scrolled(5, 3, 4, 10), 0, "a short list never scrolls");
    }
}
