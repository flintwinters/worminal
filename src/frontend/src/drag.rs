use gtk::{gdk, prelude::*};
use std::{cell::RefCell, path::Path, rc::Rc};

pub const URI: u32 = 1;
const TEXT: u32 = 2;
pub const COMMAND: u32 = 3;

pub fn command_target() -> gtk::TargetEntry {
    gtk::TargetEntry::new(
        "application/x-worminal-shortcut",
        gtk::TargetFlags::SAME_APP,
        COMMAND,
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    Link(String),
    Command(String),
}

impl Item {
    pub fn path(path: &Path, host: Option<&str>) -> Option<Self> {
        let uri = glib::filename_to_uri(path, None).ok()?;
        match host {
            Some(host) => Self::remote("sftp", host, None, uri.strip_prefix("file://")?),
            None => Some(Self::Link(uri.into())),
        }
    }

    pub fn server(endpoint: &str, port: Option<u16>) -> Option<Self> {
        Self::remote("ssh", endpoint, port, "")
    }

    fn remote(scheme: &str, destination: &str, port: Option<u16>, path: &str) -> Option<Self> {
        let (endpoint, explicit) =
            worminal_workspace::ssh::parse_destination(destination.as_ref()).ok()?;
        let (user, host) = endpoint
            .split_once('@')
            .map_or((None, endpoint), |(user, host)| (Some(user), host));
        let uri = glib::Uri::join(
            glib::UriFlags::ENCODED_PATH,
            Some(scheme),
            user,
            Some(host.trim_matches(['[', ']'])),
            port.or(explicit).map_or(-1, i32::from),
            path,
            None,
            None,
        );
        Some(Self::Link(uri.into()))
    }

    fn provide(&self, data: &gtk::SelectionData, info: u32) {
        match self {
            Self::Link(uri) if info == URI => {
                data.set_uris(&[uri]);
            }
            Self::Link(uri) => {
                let file = glib::filename_from_uri(uri)
                    .ok()
                    .filter(|(_, host)| host.is_none());
                let path = file.as_ref().and_then(|(path, _)| path.to_str());
                data.set_text(path.unwrap_or(uri));
            }
            Self::Command(name) if info == COMMAND => data.set(&data.target(), 8, name.as_bytes()),
            Self::Command(name) => {
                data.set_text(&command_text(name));
            }
        }
    }
}

pub fn command_text(name: &str) -> String {
    format!("./manage.py {name}")
}

pub struct Source(Rc<RefCell<Option<Item>>>);

impl Source {
    pub fn new(widget: &gtk::DrawingArea) -> Self {
        let item = Rc::new(RefCell::new(None::<Item>));
        widget.connect_drag_data_get(glib::clone!(@strong item => move |_, _, data, info, _| {
            if let Some(value) = item.borrow().as_ref() {
                value.provide(data, info);
            }
        }));
        widget.connect_drag_end(glib::clone!(@strong item => move |_, _| {
            item.take();
        }));
        Self(item)
    }

    pub fn start(&self, widget: &gtk::DrawingArea, event: &gdk::EventMotion, item: Item) {
        if matches!(&item, Item::Link(uri) if uri.chars().any(char::is_control)) {
            return;
        }
        let targets = match &item {
            Item::Link(_) => {
                let targets = gtk::TargetList::new(&[]);
                targets.add_uri_targets(URI);
                targets
            }
            Item::Command(_) => gtk::TargetList::new(&[command_target()]),
        };
        targets.add_text_targets(TEXT);
        self.0.replace(Some(item));
        if let Some(context) = widget.drag_begin_with_coordinates(
            &targets,
            gdk::DragAction::COPY,
            1,
            Some(event),
            -1,
            -1,
        ) {
            context.drag_set_icon_default();
        } else {
            self.0.take();
        }
    }
}

pub fn moved(widget: &gtk::DrawingArea, start: (f64, f64), end: (f64, f64)) -> bool {
    widget.drag_check_threshold(start.0 as i32, start.1 as i32, end.0 as i32, end.1 as i32)
}

pub fn connect_list(
    widget: &gtk::DrawingArea,
    pick: impl Fn(f64, f64) -> Option<Item> + 'static,
    click: impl Fn(f64, f64) + 'static,
) {
    let source = Source::new(widget);
    let press = Rc::new(RefCell::new(None));
    let pick = Rc::new(pick);
    widget.add_events(gdk::EventMask::BUTTON_RELEASE_MASK | gdk::EventMask::BUTTON1_MOTION_MASK);
    widget.connect_button_press_event(
        glib::clone!(@strong press, @strong pick => move |_, event| {
            if event.button() != 1 {
                return glib::Propagation::Proceed;
            }
            if event.event_type() == gdk::EventType::ButtonPress {
                let (x, y) = event.position();
                press.replace(Some(((x, y), pick(x, y))));
            }
            glib::Propagation::Stop
        }),
    );
    widget.connect_motion_notify_event(glib::clone!(@strong press => move |widget, event| {
        if event.state().contains(gdk::ModifierType::BUTTON1_MASK)
            && press.borrow().as_ref().is_some_and(|(start, _)| moved(widget, *start, event.position())) {
            let pending = press.take();
            if let Some((_, Some(item))) = pending {
                source.start(widget, event, item);
            }
        }
        glib::Propagation::Proceed
    }));
    widget.connect_button_release_event(move |widget, event| {
        if event.button() == 1 {
            let pending = press.take();
            if let Some(((x, y), item)) = pending {
                if !moved(widget, (x, y), event.position()) && item == pick(x, y) {
                    click(x, y);
                }
            }
        }
        glib::Propagation::Stop
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_and_server_drags_preserve_the_machine_and_escape_paths_once() {
        let path = Path::new("/a b/#x%");
        assert_eq!(
            Item::path(path, None),
            Some(Item::Link("file:///a%20b/%23x%25".into()))
        );
        assert_eq!(
            Item::path(path, Some("dev@host:2222")),
            Some(Item::Link("sftp://dev@host:2222/a%20b/%23x%25".into()))
        );
        assert_eq!(
            Item::server("dev@::1", Some(2222)),
            Some(Item::Link("ssh://dev@[::1]:2222".into()))
        );
    }
}
