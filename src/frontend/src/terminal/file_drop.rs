use super::*;
use std::os::unix::ffi::OsStrExt;

impl Inner {
    pub(super) fn connect_file_drop(self: &Rc<Self>) {
        self.widget.drag_dest_set(
            gtk::DestDefaults::ALL,
            &[
                gtk::TargetEntry::new("text/uri-list", gtk::TargetFlags::empty(), 0),
                crate::drag::command_target(),
            ],
            gdk::DragAction::COPY,
        );
        self.widget.connect_drag_data_received(
            glib::clone!(@weak self as inner => move |widget, context, _, _, data, info, time| {
                let input = if info == crate::drag::COMMAND {
                    let name = data.data();
                    worminal_protocol::worp::events::valid_command_name(&name)
                        .then(|| crate::drag::command_text(&String::from_utf8_lossy(&name)).into_bytes())
                } else {
                    dropped_links(&data.uris())
                };
                let Some(bytes) = input.filter(|_| !inner.state.borrow().destroyed) else {
                    context.drag_finish(false, false, time);
                    return;
                };
                inner.emit(Action::Claim);
                widget.grab_focus();
                if let Some(window) = widget.toplevel().and_then(|top| top.downcast::<gtk::Window>().ok()) {
                    window.present_with_time(crate::graphics_ffi::presentation_time(&window));
                }
                inner.paste_bytes(bytes);
                context.drag_finish(true, false, time);
            }),
        );
    }
}

fn dropped_links(uris: &[glib::GString]) -> Option<Vec<u8>> {
    if let [uri] = uris {
        let (scheme, _) = uri.split_once(':')?;
        if !scheme.eq_ignore_ascii_case("file") {
            if uri.chars().any(char::is_control)
                || !matches!(
                    link_action::resolve(uri),
                    Some(link_action::Action::Open(_))
                )
            {
                return None;
            }
            return Some(glib::shell_quote(uri.as_str()).as_bytes().to_vec());
        }
    }
    file_paths(uris)
}

fn file_paths(uris: &[glib::GString]) -> Option<Vec<u8>> {
    if uris.is_empty() {
        return None;
    }
    let mut bytes = Vec::new();
    for uri in uris {
        let (path, host) = glib::filename_from_uri(uri).ok()?;
        if !path.is_absolute() || host.is_some_and(|host| !host.eq_ignore_ascii_case("localhost")) {
            return None;
        }
        if !bytes.is_empty() {
            bytes.push(b' ');
        }
        bytes.extend_from_slice(glib::shell_quote(path).as_bytes());
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_quotes_each_absolute_path() {
        let uris =
            ["file:///home/user/a%20b", "file:///home/user/a%27%24x"].map(glib::GString::from);
        assert_eq!(
            file_paths(&uris).unwrap(),
            b"'/home/user/a b' '/home/user/a'\\''$x'"
        );
        assert_eq!(
            file_paths(&[glib::GString::from("file:///home/user/%FF")]).unwrap(),
            b"'/home/user/\xff'"
        );
    }

    #[test]
    fn links_paste_as_one_argument_and_never_dispatch_internal_actions() {
        assert_eq!(
            dropped_links(&["https://example.org/?a=1&b=2".into()]).unwrap(),
            b"'https://example.org/?a=1&b=2'"
        );
        for uri in [
            "worminal://input?text=echo%0A",
            "https://host/\nmore",
            "file://remote/path",
        ] {
            assert!(dropped_links(&[uri.into()]).is_none());
        }
    }

    #[test]
    fn rejects_nonlocal_or_invalid_drops_as_a_whole() {
        for uri in [
            "https://example.com/a",
            "file://other/home/a",
            "file:relative",
            "file:///bad%00name",
        ] {
            assert!(file_paths(&["file:///valid".into(), uri.into()]).is_none());
        }
        assert!(file_paths(&[]).is_none());
        assert!(file_paths(&["file://localhost/home/a".into()]).is_some());
    }
}
