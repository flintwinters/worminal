//! The file sidebar: a narrow read-only column at a terminal page's left edge listing the files in the tab's
//! working directory. The owning daemon decides whether a tab has one (`worminal.file_sidebar`) and sends
//! each listing as a `WIRE_FILES` event; a page builds its column on the first and keeps it while it lives,
//! so a window whose daemon never lists files carries no sidebar at all.
use crate::{
    fonts::Fonts,
    graphics_ffi,
    paint::{self, Metrics, Palette},
    tabs::mix,
};
use gtk::{gdk, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use worminal_protocol::{
    cell::{COLOR_DEFAULT_BACKGROUND as BG, COLOR_DEFAULT_FOREGROUND as FG},
    worp::events::FileList,
    FILES_TRUNCATED, FILES_UNREADABLE,
};

/// The column's width in terminal cells.
const SIDEBAR_CELLS: i32 = 24;
/// The palette's blue, which marks folders as `ls` colors them.
const FOLDER: u32 = 4;
/// Lines one wheel notch scrolls.
const WHEEL_LINES: f64 = 3.0;

/// The lines drawn below the header, in order: entries, then a marker for what the listing could not show.
pub fn lines(list: &FileList) -> Vec<(bool, String)> {
    let mut lines: Vec<_> = list
        .entries
        .iter()
        .map(|entry| {
            let name = String::from_utf8_lossy(&entry.name);
            if entry.directory {
                (true, format!("{name}/"))
            } else {
                (false, name.into_owned())
            }
        })
        .collect();
    if list.flags & FILES_UNREADABLE != 0 {
        lines.push((false, "(unreadable)".to_owned()));
    } else if list.flags & FILES_TRUNCATED != 0 {
        lines.push((false, "…".to_owned()));
    }
    lines
}

/// The header: the directory's own name, or the path itself at the root.
pub fn header(list: &FileList) -> String {
    let path = list.directory.strip_suffix(b"/").unwrap_or(&list.directory);
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or(path);
    String::from_utf8_lossy(if name.is_empty() {
        &list.directory
    } else {
        name
    })
    .into_owned()
}

/// The first line shown after scrolling `delta` lines from `top`, keeping the last page full.
pub fn scrolled(top: usize, delta: isize, count: usize, visible: usize) -> usize {
    top.saturating_add_signed(delta)
        .min(count.saturating_sub(visible.max(1)))
}

struct View {
    widget: gtk::DrawingArea,
    fonts: Rc<RefCell<Fonts>>,
    palette: Rc<RefCell<Palette>>,
    layout: pango::Layout,
    /// The listed directory and the header naming it.
    directory: RefCell<(Vec<u8>, String)>,
    lines: RefCell<Vec<(bool, String)>>,
    top: Cell<usize>,
    /// Smooth-scroll distance not yet amounting to a line.
    wheel: Cell<f64>,
}

impl View {
    fn metrics(&self) -> Metrics {
        self.fonts.borrow_mut().resolve(&self.layout).metrics
    }
    /// Entry lines fully on screen below the header.
    fn visible(&self, metrics: Metrics) -> usize {
        usize::try_from((self.widget.allocated_height() / metrics.height.max(1) - 1).max(0))
            .unwrap_or(0)
    }
    fn show(&self, cr: &cairo::Context, text: &str, line: i32, metrics: Metrics) {
        self.layout.set_text(text);
        let baseline =
            line * metrics.height + (metrics.height - metrics.ink_height) / 2 + metrics.ascent;
        cr.move_to(
            f64::from(metrics.width),
            f64::from(baseline) - f64::from(self.layout.baseline()) / f64::from(pango::SCALE),
        );
        graphics_ffi::show_layout(cr, &self.layout);
    }
    fn draw(&self, cr: &cairo::Context, width: i32, height: i32) -> Result<(), cairo::Error> {
        let metrics = self.metrics();
        let (background, foreground, folder) = {
            let palette = self.palette.borrow();
            (palette.color(BG), palette.color(FG), palette.color(FOLDER))
        };
        paint::source(cr, &background);
        cr.paint()?;
        // The column's edge, in the same faint line the split panes and side panel use.
        paint::source(cr, &mix(&background, &foreground, 0.3));
        cr.rectangle(f64::from(width - 1), 0.0, 1.0, f64::from(height));
        cr.fill()?;
        self.layout
            .set_width((width - 2 * metrics.width - 1).max(metrics.width) * pango::SCALE);
        self.layout.set_ellipsize(pango::EllipsizeMode::End);
        paint::source(cr, &mix(&background, &foreground, 0.6));
        self.show(cr, &self.directory.borrow().1, 0, metrics);
        let lines = self.lines.borrow();
        let top = scrolled(self.top.get(), 0, lines.len(), self.visible(metrics));
        self.top.set(top);
        for (line, (directory, text)) in lines.iter().skip(top).enumerate() {
            let line = i32::try_from(line).unwrap_or(i32::MAX - 1) + 1;
            if line * metrics.height >= height {
                break;
            }
            paint::source(cr, if *directory { &folder } else { &foreground });
            self.show(cr, text, line, metrics);
        }
        Ok(())
    }
    fn scroll(&self, event: &gdk::EventScroll) {
        let lines = match event.direction() {
            gdk::ScrollDirection::Up => -WHEEL_LINES,
            gdk::ScrollDirection::Down => WHEEL_LINES,
            gdk::ScrollDirection::Smooth => event.delta().1 * WHEEL_LINES,
            _ => return,
        } + self.wheel.get();
        let whole = lines.trunc();
        self.wheel.set(lines - whole);
        let count = self.lines.borrow().len();
        let top = scrolled(
            self.top.get(),
            whole as isize,
            count,
            self.visible(self.metrics()),
        );
        if top != self.top.replace(top) {
            self.widget.queue_draw();
        }
    }
}

/// A page's sidebar, cheap to clone; the page's other clones share it.
#[derive(Clone, Default)]
pub struct FileSidebar(Rc<RefCell<Option<Rc<View>>>>);

impl FileSidebar {
    /// Show `list` at the start of `page`, building the column on the first listing.
    pub fn update(
        &self,
        page: &gtk::Box,
        fonts: &Rc<RefCell<Fonts>>,
        palette: &Rc<RefCell<Palette>>,
        list: &FileList,
    ) {
        let view = self
            .0
            .borrow_mut()
            .get_or_insert_with(|| build(page, fonts, palette))
            .clone();
        // A new directory starts at its top; a refreshed one keeps the reader's place.
        if view.directory.borrow().0 != list.directory {
            view.top.set(0);
            *view.directory.borrow_mut() = (list.directory.clone(), header(list));
        }
        *view.lines.borrow_mut() = lines(list);
        view.widget.queue_draw();
    }
}

fn build(page: &gtk::Box, fonts: &Rc<RefCell<Fonts>>, palette: &Rc<RefCell<Palette>>) -> Rc<View> {
    let widget = gtk::DrawingArea::new();
    widget.add_events(gdk::EventMask::SCROLL_MASK | gdk::EventMask::SMOOTH_SCROLL_MASK);
    let layout = widget.create_pango_layout(None);
    let view = Rc::new(View {
        widget,
        fonts: fonts.clone(),
        palette: palette.clone(),
        layout,
        directory: RefCell::default(),
        lines: RefCell::new(Vec::new()),
        top: Cell::new(0),
        wheel: Cell::new(0.0),
    });
    view.widget
        .set_size_request(SIDEBAR_CELLS * view.metrics().width, -1);
    view.widget.connect_draw(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |widget, cr| {
            if let Err(error) = view.draw(cr, widget.allocated_width(), widget.allocated_height()) {
                eprintln!("worminal: file sidebar: {error}");
            }
            glib::Propagation::Stop
        }),
    );
    view.widget.connect_scroll_event(
        glib::clone!(@weak view => @default-return glib::Propagation::Proceed,
            move |_, event| {
            view.scroll(event);
            glib::Propagation::Stop
        }),
    );
    page.pack_start(&view.widget, false, false, 0);
    page.reorder_child(&view.widget, 0);
    view.widget.show();
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use worminal_protocol::worp::events::FileEntry;

    fn listing(directory: &[u8], flags: u32) -> FileList {
        FileList {
            directory: directory.to_vec(),
            flags,
            entries: vec![
                FileEntry {
                    directory: true,
                    name: b"src".to_vec(),
                },
                FileEntry {
                    directory: false,
                    name: b"README".to_vec(),
                },
            ],
        }
    }

    #[test]
    fn folders_are_marked_and_unseen_entries_are_announced() {
        let plain = lines(&listing(b"/home/user", 0));
        assert_eq!(
            plain,
            [(true, "src/".to_owned()), (false, "README".to_owned())]
        );
        assert_eq!(
            lines(&listing(b"/", FILES_TRUNCATED)).last().unwrap().1,
            "…"
        );
        assert_eq!(
            lines(&listing(b"/", FILES_UNREADABLE | FILES_TRUNCATED))
                .last()
                .unwrap()
                .1,
            "(unreadable)"
        );
    }

    #[test]
    fn the_header_names_the_directory_itself() {
        assert_eq!(header(&listing(b"/home/user/project", 0)), "project");
        assert_eq!(header(&listing(b"/home/user/", 0)), "user");
        assert_eq!(header(&listing(b"/", 0)), "/");
    }

    #[test]
    fn scrolling_stays_within_the_listing_and_keeps_the_last_page_full() {
        assert_eq!(scrolled(0, -3, 50, 10), 0);
        assert_eq!(scrolled(0, 3, 50, 10), 3);
        assert_eq!(scrolled(38, 3, 50, 10), 40);
        assert_eq!(scrolled(5, 3, 4, 10), 0, "a short listing never scrolls");
    }
}
