//! Local images in browser tabs, drawn without WebKit. A new WebKit view takes hundreds of milliseconds before its
//! first document appears; gdk-pixbuf decodes a typical image in a few. The daemon still records such a tab as a
//! browser tab with a `file://` URL, so restart recovery, window moves and the agent API treat both alike.
use gtk::{
    gdk::{self, prelude::*},
    gdk_pixbuf::{Pixbuf, PixbufAnimation, PixbufAnimationIter},
    gio,
    prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::SystemTime,
};

/// Whether the file at `path` is an image, judged by its name alone.
pub(crate) fn is_image(path: &Path) -> bool {
    gio::content_type_get_mime_type(&crate::file_sidebar::guess(path))
        .is_some_and(|mime| mime.starts_with("image/"))
}

/// The local image file a browser URL names.
pub(crate) fn local_image(url: &str) -> Option<PathBuf> {
    let (path, host) = glib::filename_from_uri(url).ok()?;
    let local = host.is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost"));
    (local && is_image(&path)).then_some(path)
}

enum Frame {
    None,
    Still(Pixbuf),
    Animated(PixbufAnimationIter),
}

struct Inner {
    widget: gtk::Overlay,
    area: gtk::DrawingArea,
    error: gtk::Label,
    frame: RefCell<Frame>,
    path: RefCell<PathBuf>,
    /// Counts loads, so a slower earlier load or its animation timer cannot replace a later one.
    generation: Cell<u64>,
    /// The window's zoom step, as browser views receive it.
    zoom: Cell<f64>,
    background: Cell<gdk::RGBA>,
    title: Box<dyn Fn(&str)>,
}

#[derive(Clone)]
pub(crate) struct ImageView(Rc<Inner>);

impl ImageView {
    /// An empty view; `title` receives the file name of each image it loads.
    pub fn new(title: impl Fn(&str) + 'static) -> Self {
        let widget = gtk::Overlay::new();
        let area = gtk::DrawingArea::new();
        area.set_can_focus(true);
        let error = gtk::Label::new(None);
        error.set_line_wrap(true);
        error.set_no_show_all(true);
        widget.add(&area);
        widget.add_overlay(&error);
        let inner = Rc::new(Inner {
            widget,
            area,
            error,
            frame: RefCell::new(Frame::None),
            path: RefCell::default(),
            generation: Cell::new(0),
            zoom: Cell::new(0.0),
            background: Cell::new(gdk::RGBA::BLACK),
            title: Box::new(title),
        });
        let weak = Rc::downgrade(&inner);
        inner.area.connect_draw(move |widget, cr| {
            if let Some(inner) = weak.upgrade() {
                if let Err(error) =
                    inner.draw(cr, widget.allocated_width(), widget.allocated_height())
                {
                    eprintln!("worminal: image view: {error}");
                }
            }
            glib::Propagation::Stop
        });
        Self(inner)
    }
    pub fn widget(&self) -> gtk::Widget {
        self.0.widget.clone().upcast()
    }
    pub fn focus(&self) {
        self.0.area.grab_focus();
    }
    pub fn navigate(&self, url: &str) {
        if let Some(path) = local_image(url) {
            *self.0.path.borrow_mut() = path;
            load(&self.0);
        }
    }
    /// F5 and Ctrl+R reload the file, with or without the modifiers that bypass a browser's cache.
    pub fn shortcut(&self, event: &gdk::EventKey) -> bool {
        let control = event.state().contains(gdk::ModifierType::CONTROL_MASK);
        let key = event.keyval().to_lower();
        let reload = key == gdk::keys::constants::F5 || (control && key == gdk::keys::constants::r);
        if reload {
            load(&self.0);
        }
        reload
    }
    pub fn zoom(&self, zoom: f64) {
        self.0.zoom.set(zoom);
        self.0.area.queue_draw();
    }
    pub fn background(&self, color: gdk::RGBA) {
        self.0.background.set(color);
        self.0.area.queue_draw();
    }
}

impl Inner {
    /// Large images shrink to fit the view and small ones keep their size; zoom scales either.
    fn draw(&self, cr: &cairo::Context, width: i32, height: i32) -> Result<(), cairo::Error> {
        crate::paint::source(cr, &self.background.get());
        cr.paint()?;
        let pixbuf = match &*self.frame.borrow() {
            Frame::None => return Ok(()),
            Frame::Still(pixbuf) => pixbuf.clone(),
            Frame::Animated(iter) => iter.pixbuf(),
        };
        let (width, height) = (f64::from(width), f64::from(height));
        let (image_width, image_height) = (f64::from(pixbuf.width()), f64::from(pixbuf.height()));
        let scale = (width / image_width).min(height / image_height).min(1.0)
            * worminal_browser_api::zoom_scale(self.zoom.get());
        // An unallocated view has no room for the image, and cairo rejects a zero scale.
        if scale <= 0.0 {
            return Ok(());
        }
        cr.translate(
            ((width - image_width * scale) / 2.0).round(),
            ((height - image_height * scale) / 2.0).round(),
        );
        cr.scale(scale, scale);
        cr.set_source_pixbuf(&pixbuf, 0.0, 0.0);
        cr.source().set_filter(cairo::Filter::Good);
        cr.paint()
    }
}

/// Decode the view's file off the main loop: reading it could block on a stalled mount.
fn load(inner: &Rc<Inner>) {
    let generation = inner.generation.get() + 1;
    inner.generation.set(generation);
    let path = inner.path.borrow().clone();
    if let Some(name) = path.file_name() {
        (inner.title)(&name.to_string_lossy());
    }
    let weak = Rc::downgrade(inner);
    let current = move || {
        weak.upgrade()
            .filter(|inner| inner.generation.get() == generation)
    };
    gio::File::for_path(&path).read_async(
        glib::Priority::DEFAULT,
        gio::Cancellable::NONE,
        move |stream| match stream {
            Ok(stream) => PixbufAnimation::from_stream_async(
                &stream,
                gio::Cancellable::NONE,
                move |animation| {
                    if let Some(inner) = current() {
                        show(&inner, animation);
                    }
                },
            ),
            Err(error) => {
                if let Some(inner) = current() {
                    show(&inner, Err(error));
                }
            }
        },
    );
}

fn show(inner: &Rc<Inner>, animation: Result<PixbufAnimation, glib::Error>) {
    let frame = match animation {
        Ok(animation) if animation.is_static_image() => {
            animation.static_image().map_or(Frame::None, Frame::Still)
        }
        Ok(animation) => Frame::Animated(animation.iter(None)),
        Err(error) => {
            inner.error.set_text(&format!(
                "{}: {}",
                inner.path.borrow().display(),
                error.message()
            ));
            inner.error.show();
            Frame::None
        }
    };
    if !matches!(frame, Frame::None) {
        inner.error.hide();
    }
    let animated = matches!(frame, Frame::Animated(_));
    *inner.frame.borrow_mut() = frame;
    inner.area.queue_draw();
    if animated {
        advance(Rc::downgrade(inner), inner.generation.get());
    }
}

/// Show each animation frame for its delay; a frame without one is the last.
fn advance(weak: Weak<Inner>, generation: u64) {
    let Some(inner) = weak.upgrade() else {
        return;
    };
    let Frame::Animated(iter) = &*inner.frame.borrow() else {
        return;
    };
    let Some(delay) = iter.delay_time() else {
        return;
    };
    glib::timeout_add_local_once(delay, move || {
        let Some(inner) = weak
            .upgrade()
            .filter(|inner| inner.generation.get() == generation)
        else {
            return;
        };
        if let Frame::Animated(iter) = &*inner.frame.borrow() {
            iter.advance(SystemTime::now());
        }
        inner.area.queue_draw();
        advance(weak, generation);
    });
}

#[cfg(test)]
mod tests {
    use super::local_image;
    use std::path::Path;

    #[test]
    fn only_local_image_files_skip_webkit() {
        assert_eq!(
            local_image("file:///a/b.png").as_deref(),
            Some(Path::new("/a/b.png"))
        );
        assert_eq!(
            local_image("file:///a/b%20c.JPG").as_deref(),
            Some(Path::new("/a/b c.JPG"))
        );
        assert!(local_image("file://localhost/a/b.gif").is_some());
        for other in [
            "file:///a/index.html",
            "file:///a/b.txt",
            "file://elsewhere/a/b.png",
            "https://example.com/b.png",
            "worminal-ssh-proxy:host:22/http://localhost/b.png",
            "about:blank",
        ] {
            assert!(local_image(other).is_none(), "{other}");
        }
    }
}
